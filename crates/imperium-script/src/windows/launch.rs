//! The confined launch.
//!
//! In order, failing closed at every step (each error names its stage):
//!
//! 1. `token`: a restricted copy of the daemon's token (`CreateRestrictedToken` with
//!    `DISABLE_MAX_PRIVILEGE`, the Administrators group deny-only), every remaining privilege
//!    removed but `SeChangeNotifyPrivilege` (bypass traverse checking, which every Low and
//!    AppContainer process holds; without it the container would need an entry on every folder
//!    above its executable), and its integrity lowered to Low.
//! 2. `appcontainer`: the worker's AppContainer ([`super::appcontainer`]): its package SID, and
//!    read and execute on the program for that SID when nothing grants it yet.
//! 3. `job`: a job object with a memory limit of twice `script_memory_mb`, one active process,
//!    kill-on-close, death on an unhandled exception, every UI restriction, and no breakaway.
//! 4. `folder`: an empty working folder outside the daemon's labelled folders, labelled Low and
//!    readable by the package SID.
//! 5. `pipes`: three named pipes (stdin, stdout, stderr) whose names are random and whose only
//!    access is the daemon's user at Medium integrity, each opened once by the daemon for the
//!    child (not inheritable) and accepting no other client.
//! 6. `process`: `CreateProcessAsUserW` with the token, in the AppContainer with no capabilities
//!    (`PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES`), suspended, with an environment of only the
//!    folder variables an AppContainer launch needs ([`CONTAINER_VARIABLES`]), the
//!    working folder, and no handle inheritance at all. It is detached from any console: a
//!    console would need a `conhost` process, which the job's one-process limit refuses (the
//!    worker then dies with `STATUS_DLL_INIT_FAILED`).
//! 7. `access`: every worker runs in the one AppContainer, so the process and its first thread are
//!    created with an access list of only the daemon's user and the system (`owner_only`), and
//!    the same list becomes the default of the suspended child's token, for the threads it starts
//!    later (`restrict_default_dacl`). No worker can then open another one.
//! 8. `handles`: the three pipe ends are duplicated into the suspended child (`DuplicateHandle`)
//!    and written as its standard handles into its process parameters, where `GetStdHandle`
//!    reads them. No handle the daemon holds is ever inheritable, so a process the daemon starts
//!    meanwhile (a `run_command`) cannot inherit a pipe end (found in review).
//! 9. `assign`: the process joins the job while it is still suspended.
//! 10. `resume`: only then does its thread start.
//!
//! The worker itself refuses to run unless its token is Low, holds no privilege but
//! `SeChangeNotifyPrivilege`, is an AppContainer token and it is in a job (the worker crate's
//! `confine/windows.rs`), so a launch that skipped one of those steps still runs no program.
//!
//! Steps 1 and 6 to 10 are `ConfinedLaunch`. The worker ([`spawn`]) and the throwaway sandbox's
//! commands ([`spawn_tree`]) both go through it; what differs is the container, its capabilities,
//! the access list, the environment, the job and how the standard handles arrive.

use std::{
    ffi::{OsStr, OsString, c_void},
    io,
    mem::{offset_of, size_of, size_of_val},
    os::windows::io::{AsRawHandle as _, BorrowedHandle},
    path::{Path, PathBuf},
    ptr,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use windows_sys::Wdk::System::Threading::NtQueryInformationProcess;
use windows_sys::Wdk::System::Threading::ProcessBasicInformation;
use windows_sys::Win32::Foundation::DUPLICATE_SAME_ACCESS;
use windows_sys::Win32::Foundation::DuplicateHandle;
use windows_sys::Win32::Foundation::GENERIC_READ;
use windows_sys::Win32::Foundation::GENERIC_WRITE;
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Security::SECURITY_CAPABILITIES;
use windows_sys::Win32::Security::SID_AND_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::CreateFileW;
use windows_sys::Win32::Storage::FileSystem::FILE_TYPE_CHAR;
use windows_sys::Win32::Storage::FileSystem::GetFileType;
use windows_sys::Win32::Storage::FileSystem::OPEN_EXISTING;
use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Diagnostics::Debug::WriteProcessMemory;
use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
use windows_sys::Win32::System::JobObjects::CreateJobObjectW;
use windows_sys::Win32::System::JobObjects::JOB_OBJECT_LIMIT;
use windows_sys::Win32::System::JobObjects::JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
use windows_sys::Win32::System::JobObjects::JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
use windows_sys::Win32::System::JobObjects::JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
use windows_sys::Win32::System::JobObjects::JOB_OBJECT_LIMIT_PROCESS_MEMORY;
use windows_sys::Win32::System::JobObjects::JOB_OBJECT_UILIMIT_DESKTOP;
use windows_sys::Win32::System::JobObjects::JOB_OBJECT_UILIMIT_DISPLAYSETTINGS;
use windows_sys::Win32::System::JobObjects::JOB_OBJECT_UILIMIT_EXITWINDOWS;
use windows_sys::Win32::System::JobObjects::JOB_OBJECT_UILIMIT_GLOBALATOMS;
use windows_sys::Win32::System::JobObjects::JOB_OBJECT_UILIMIT_HANDLES;
use windows_sys::Win32::System::JobObjects::JOB_OBJECT_UILIMIT_READCLIPBOARD;
use windows_sys::Win32::System::JobObjects::JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS;
use windows_sys::Win32::System::JobObjects::JOB_OBJECT_UILIMIT_WRITECLIPBOARD;
use windows_sys::Win32::System::JobObjects::JOBOBJECT_BASIC_UI_RESTRICTIONS;
use windows_sys::Win32::System::JobObjects::JOBOBJECT_EXTENDED_LIMIT_INFORMATION;
use windows_sys::Win32::System::JobObjects::JobObjectBasicUIRestrictions;
use windows_sys::Win32::System::JobObjects::JobObjectExtendedLimitInformation;
use windows_sys::Win32::System::JobObjects::SetInformationJobObject;
use windows_sys::Win32::System::JobObjects::TerminateJobObject;
use windows_sys::Win32::System::Threading::CREATE_SUSPENDED;
use windows_sys::Win32::System::Threading::CREATE_UNICODE_ENVIRONMENT;
use windows_sys::Win32::System::Threading::CreateProcessAsUserW;
use windows_sys::Win32::System::Threading::DETACHED_PROCESS;
use windows_sys::Win32::System::Threading::DeleteProcThreadAttributeList;
use windows_sys::Win32::System::Threading::EXTENDED_STARTUPINFO_PRESENT;
use windows_sys::Win32::System::Threading::GetCurrentProcess;
use windows_sys::Win32::System::Threading::GetExitCodeProcess;
use windows_sys::Win32::System::Threading::INFINITE;
use windows_sys::Win32::System::Threading::InitializeProcThreadAttributeList;
use windows_sys::Win32::System::Threading::PEB;
use windows_sys::Win32::System::Threading::PROC_THREAD_ATTRIBUTE_HANDLE_LIST;
use windows_sys::Win32::System::Threading::PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES;
use windows_sys::Win32::System::Threading::PROCESS_BASIC_INFORMATION;
use windows_sys::Win32::System::Threading::PROCESS_INFORMATION;
use windows_sys::Win32::System::Threading::RTL_USER_PROCESS_PARAMETERS;
use windows_sys::Win32::System::Threading::ResumeThread;
use windows_sys::Win32::System::Threading::STARTF_USESTDHANDLES;
use windows_sys::Win32::System::Threading::STARTUPINFOEXW;
use windows_sys::Win32::System::Threading::TerminateProcess;
use windows_sys::Win32::System::Threading::UpdateProcThreadAttribute;
use windows_sys::Win32::System::Threading::WaitForSingleObject;

use super::Descriptor;
use super::Handle;
use super::appcontainer;
use super::appcontainer::Sid;
use super::current_user_sid;
use super::labels;
use super::wide;

/// The worker's working folder: labelled Low (and what it holds inherits that), so the Low worker
/// may use it.
const LOW_FOLDER_LABEL: &str = "S:(ML;OICI;NW;;;LW)";

/// `SE_GROUP_ENABLED`: a capability in a [`SECURITY_CAPABILITIES`] list counts.
const SE_GROUP_ENABLED: u32 = 4;

/// A program launched confined, with the daemon's ends of its pipes.
#[derive(Debug)]
pub struct Confined {
    pub process: ConfinedProcess,
    pub stdin: NamedPipeServer,
    pub stdout: NamedPipeServer,
    pub stderr: NamedPipeServer,
    /// The working folder, removed when dropped.
    pub folder: LowFolder,
}

/// The confined process and its job. Dropping it closes the job, which kills the process.
#[derive(Debug)]
pub struct ConfinedProcess {
    process: Arc<Handle>,
    job: Handle,
    pid: u32,
}

impl ConfinedProcess {
    /// The process id.
    #[must_use]
    pub fn id(&self) -> u32 {
        self.pid
    }

    /// Ends every process in the job; does not wait.
    pub fn kill(&self) {
        // SAFETY: the job handle this struct owns.
        unsafe { TerminateJobObject(self.job.0, 1) };
    }

    /// Waits for the process to exit and returns its exit code.
    pub async fn wait(&self) -> Option<u32> {
        let process = Arc::clone(&self.process);
        tokio::task::spawn_blocking(move || wait_for(&process))
            .await
            .ok()
            .flatten()
    }

    /// As [`Self::wait`], blocking this thread.
    #[must_use]
    pub fn wait_blocking(&self) -> Option<u32> {
        wait_for(&self.process)
    }
}

/// Waits for `process` to exit; its exit code.
fn wait_for(process: &Handle) -> Option<u32> {
    // SAFETY: the process handle stays open while it is borrowed here.
    unsafe { WaitForSingleObject(process.0, INFINITE) };
    let mut code = 0_u32;
    // SAFETY: as above, with a valid out-pointer.
    (unsafe { GetExitCodeProcess(process.0, &raw mut code) } != 0).then_some(code)
}

impl Drop for ConfinedProcess {
    fn drop(&mut self) {
        // Closing the job kills it too (kill-on-close); ending it first does not depend on this
        // being the last handle.
        self.kill();
    }
}

/// The worker's empty working folder, labelled Low, removed when dropped.
#[derive(Debug)]
pub struct LowFolder(PathBuf);

impl LowFolder {
    fn create() -> Result<Self, String> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "imperium-script-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).map_err(|err| format!("{}: {err}", path.display()))?;
        let folder = Self(path);
        labels::set_label(&folder.0, LOW_FOLDER_LABEL)
            .map_err(|err| format!("cannot label {} Low: {err}", folder.0.display()))?;
        appcontainer::grant_read_execute(&folder.0, true)?;
        Ok(folder)
    }

    /// The folder's path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for LowFolder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir(&self.0);
    }
}

/// Launches `program` with `args`, confined. `memory_mb` sizes the job's memory limit (twice it).
/// `forced` names a stage to fail instead of applying it (a test hook). Errors name the stage.
pub fn spawn(
    program: &Path,
    args: &[OsString],
    memory_mb: u64,
    forced: Option<&str>,
) -> Result<Confined, String> {
    let fail_if = |stage: &str| fail_if(forced, stage);

    fail_if("token")?;
    let token = low_token().map_err(|err| format!("token: {err}"))?;
    fail_if("appcontainer")?;
    let package = appcontainer::package_sid()
        .and_then(|sid| appcontainer::grant_read_execute(program, false).map(|()| sid))
        .map_err(|err| format!("appcontainer: {err}"))?;
    fail_if("job")?;
    let job = job(memory_mb).map_err(|err| format!("job: {err}"))?;
    fail_if("folder")?;
    let folder = LowFolder::create().map_err(|err| format!("folder: {err}"))?;
    fail_if("pipes")?;
    let pipes = Pipes::create().map_err(|err| format!("pipes: {err}"))?;

    let access = owner_only().map_err(|err| format!("access: {err}"))?;

    fail_if("process")?;
    let environment = container_environment();
    #[cfg(test)]
    tests::before_create(&pipes.child.iter().map(|end| end.0).collect::<Vec<_>>());
    let Pipes { servers, child } = pipes;
    let process = ConfinedLaunch {
        token: &token,
        container: package,
        capabilities: &[],
        access: &access,
        program,
        command: &command_line(program, args),
        folder: folder.path(),
        environment: &environment,
        // No console: it would need a `conhost`, which the one-process limit refuses.
        detached: true,
        stdio: ChildStdio::Written(child),
    }
    .start(job, forced)?;
    let [stdin, stdout, stderr] = servers;
    Ok(Confined {
        process,
        stdin,
        stdout,
        stderr,
        folder,
    })
}

/// The test hook: an error when `stage` is the one `forced` to fail.
fn fail_if(forced: Option<&str>, stage: &str) -> Result<(), String> {
    if forced == Some(stage) {
        Err(format!("{stage}: forced to fail by the test hook"))
    } else {
        Ok(())
    }
}

/// How a confined process gets its standard input, output and error.
enum ChildStdio {
    /// Duplicated into the suspended process and written into its parameters (step 8). Nothing is
    /// inheritable, so a process this one starts meanwhile cannot take them.
    Written([Handle; 3]),
    /// Inheritable handles, the only ones the process inherits (a handle list). For a launcher that
    /// starts nothing else: its console programs pass their standard handles on to their children.
    Listed([Handle; 3]),
}

/// A program started suspended in an AppContainer with a restricted token, put in its job, and only
/// then resumed (steps 6 to 10).
struct ConfinedLaunch<'a> {
    /// The token of step 1.
    token: &'a Handle,
    /// The container's package SID.
    container: &'a Sid,
    capabilities: &'a [Sid],
    /// The access list of the process and its threads, and the default of what it creates (step 7).
    access: &'a Descriptor,
    /// The program, an absolute path.
    program: &'a Path,
    /// The whole command line.
    command: &'a str,
    folder: &'a Path,
    /// The environment block.
    environment: &'a [u16],
    /// No console at all; otherwise the process shares its parent's.
    detached: bool,
    stdio: ChildStdio,
}

impl ConfinedLaunch<'_> {
    /// Starts the process in `job`. Errors name the stage; a process whose launch fails after its
    /// creation is ended before it ran an instruction.
    fn start(self, job: Handle, forced: Option<&str>) -> Result<ConfinedProcess, String> {
        let child = create_suspended(&self).map_err(|err| format!("process: {err}"))?;
        let process = Handle(child.hProcess);
        let thread = Handle(child.hThread);
        // From here on dropping `confined` ends the process, whatever fails.
        let confined = ConfinedProcess {
            process: Arc::new(process),
            job,
            pid: child.dwProcessId,
        };
        let access = self.access;
        let stdio = self.stdio;

        let assign = (|| {
            fail_if(forced, "access")?;
            restrict_default_dacl(confined.process.0, access)
                .map_err(|err| format!("access: {err}"))?;
            fail_if(forced, "handles")?;
            if let ChildStdio::Written(ends) = &stdio {
                give_standard_handles(confined.process.0, ends)
                    .map_err(|err| format!("handles: {err}"))?;
            }
            // The child holds its own copies now.
            drop(stdio);
            fail_if(forced, "assign")?;
            // SAFETY: both handles are open and owned here; the process is still suspended.
            if unsafe { AssignProcessToJobObject(confined.job.0, confined.process.0) } == 0 {
                return Err(format!("assign: {}", io::Error::last_os_error()));
            }
            fail_if(forced, "resume")?;
            // SAFETY: the primary thread of the suspended process, owned here.
            if unsafe { ResumeThread(thread.0) } == u32::MAX {
                return Err(format!("resume: {}", io::Error::last_os_error()));
            }
            Ok(())
        })();
        if let Err(err) = assign {
            // It may not be in the job yet, so end it directly.
            // SAFETY: the process handle owned by `confined`.
            unsafe { TerminateProcess(confined.process.0, 1) };
            return Err(err);
        }
        Ok(confined)
    }
}

/// A command of the throwaway sandbox: a process tree in an AppContainer.
#[derive(Debug)]
pub struct TreeLaunch<'a> {
    /// The container's package SID.
    pub container: &'a Sid,
    /// The capabilities its token carries.
    pub capabilities: &'a [Sid],
    /// The SID the tree's own processes are open to, besides the user and the system: one no other
    /// tree in the same container carries.
    pub own: &'a Sid,
    /// The program, an absolute path.
    pub program: &'a Path,
    /// The whole command line, the program's own name first ([`command_line`]).
    pub command: &'a str,
    pub folder: &'a Path,
    /// The whole environment. It must hold [`CONTAINER_VARIABLES`]; Windows points `LOCALAPPDATA`,
    /// `TEMP` and `TMP` at `Packages\<container>\AC` under the `LOCALAPPDATA` given.
    pub environment: &'a [(OsString, OsString)],
    /// Standard input, output and error. The process gets copies of these three handles and no
    /// other handle of this process.
    pub stdio: [BorrowedHandle<'a>; 3],
}

/// Starts `launch` in a job that ends the whole tree when the returned process is dropped (the caps
/// are those of the job the caller itself is in). Only for a process that starts nothing else: the
/// copies of the standard handles are inheritable until this returns. Errors name the stage.
pub fn spawn_tree(launch: &TreeLaunch<'_>) -> Result<ConfinedProcess, String> {
    let token = low_token().map_err(|err| format!("token: {err}"))?;
    let access = tree_access(launch.own).map_err(|err| format!("access: {err}"))?;
    let job = limited_job(
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION,
        |_| {},
    )
    .map_err(|err| format!("job: {err}"))?;
    let copy = |handle: BorrowedHandle<'_>| {
        inheritable_copy(handle).map_err(|err| format!("handles: {err}"))
    };
    let [stdin, stdout, stderr] = launch.stdio;
    let stdio = [copy(stdin)?, copy(stdout)?, copy(stderr)?];
    ConfinedLaunch {
        token: &token,
        container: launch.container,
        capabilities: launch.capabilities,
        access: &access,
        program: launch.program,
        command: launch.command,
        folder: launch.folder,
        environment: &environment_block(launch.environment),
        detached: false,
        stdio: ChildStdio::Listed(stdio),
    }
    .start(job, None)
}

/// The access list of a tree's processes, and the default of what they create: the user, the system
/// and `own`. The default Windows would use names the package SID, which other trees share.
fn tree_access(own: &Sid) -> io::Result<Descriptor> {
    Descriptor::from_sddl(&format!(
        "D:P(A;;GA;;;{})(A;;GA;;;SY)(A;;GA;;;{})",
        current_user_sid()?,
        own.to_text()?
    ))
}

/// An inheritable copy of `handle`.
fn inheritable_copy(handle: BorrowedHandle<'_>) -> io::Result<Handle> {
    let mut copy: HANDLE = ptr::null_mut();
    // SAFETY: `handle` is open while borrowed; the copy goes to this process, into a valid
    // out-pointer.
    if unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            handle.as_raw_handle(),
            GetCurrentProcess(),
            &raw mut copy,
            0,
            1,
            DUPLICATE_SAME_ACCESS,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(Handle(copy))
}

/// Whether `handle` is a character device: a console, or `NUL`.
#[must_use]
pub fn is_character_device(handle: BorrowedHandle<'_>) -> bool {
    // SAFETY: `handle` is open while borrowed.
    unsafe { GetFileType(handle.as_raw_handle()) == FILE_TYPE_CHAR }
}

/// A new job object with the limits `flags` names; `set` fills in their values.
fn limited_job(
    flags: JOB_OBJECT_LIMIT,
    set: impl FnOnce(&mut JOBOBJECT_EXTENDED_LIMIT_INFORMATION),
) -> io::Result<Handle> {
    // SAFETY: no attributes and no name: an anonymous job.
    let job = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
    if job.is_null() {
        return Err(io::Error::last_os_error());
    }
    let job = Handle(job);
    // SAFETY: an all-zero JOBOBJECT_EXTENDED_LIMIT_INFORMATION is a valid "no limits" value.
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    limits.BasicLimitInformation.LimitFlags = flags;
    set(&mut limits);
    // SAFETY: `job` is open; `limits` is the structure the class names, with its size.
    if unsafe {
        SetInformationJobObject(
            job.0,
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(job)
}

/// The worker's job object (step 3).
fn job(memory_mb: u64) -> io::Result<Handle> {
    let job = limited_job(
        JOB_OBJECT_LIMIT_PROCESS_MEMORY
            | JOB_OBJECT_LIMIT_ACTIVE_PROCESS
            | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
            | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION,
        |limits| {
            limits.BasicLimitInformation.ActiveProcessLimit = 1;
            limits.ProcessMemoryLimit =
                usize::try_from(memory_mb.saturating_mul(2 * 1024 * 1024)).unwrap_or(usize::MAX);
        },
    )?;
    let ui = JOBOBJECT_BASIC_UI_RESTRICTIONS {
        UIRestrictionsClass: JOB_OBJECT_UILIMIT_DESKTOP
            | JOB_OBJECT_UILIMIT_DISPLAYSETTINGS
            | JOB_OBJECT_UILIMIT_EXITWINDOWS
            | JOB_OBJECT_UILIMIT_GLOBALATOMS
            | JOB_OBJECT_UILIMIT_HANDLES
            | JOB_OBJECT_UILIMIT_READCLIPBOARD
            | JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS
            | JOB_OBJECT_UILIMIT_WRITECLIPBOARD,
    };
    // SAFETY: as above, for the UI restrictions.
    if unsafe {
        SetInformationJobObject(
            job.0,
            JobObjectBasicUIRestrictions,
            (&raw const ui).cast(),
            size_of::<JOBOBJECT_BASIC_UI_RESTRICTIONS>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(job)
}

/// The three pipes of step 4: the daemon's ends (stdin, stdout, stderr) and the child's.
struct Pipes {
    servers: [NamedPipeServer; 3],
    child: [Handle; 3],
}

impl Pipes {
    fn create() -> io::Result<Self> {
        // Only this user, at Medium integrity: a Low process can neither open nor read them.
        let sddl = format!("D:P(A;;GA;;;{})S:(ML;;NWNR;;;ME)", current_user_sid()?);
        let mut random = [0_u8; 16];
        getrandom::fill(&mut random).map_err(io::Error::other)?;
        let stem: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
        let stdin = Self::pair(&format!(r"\\.\pipe\imperium-script-{stem}-in"), &sddl, true)?;
        let stdout = Self::pair(
            &format!(r"\\.\pipe\imperium-script-{stem}-out"),
            &sddl,
            false,
        )?;
        let stderr = Self::pair(
            &format!(r"\\.\pipe\imperium-script-{stem}-err"),
            &sddl,
            false,
        )?;
        Ok(Self {
            servers: [stdin.0, stdout.0, stderr.0],
            child: [stdin.1, stdout.1, stderr.1],
        })
    }

    /// One pipe: the daemon writes when `to_child`, reads otherwise. The child's end is opened
    /// here, not inheritable, and is the pipe's only client; step 8 duplicates it into the child.
    fn pair(name: &str, sddl: &str, to_child: bool) -> io::Result<(NamedPipeServer, Handle)> {
        let descriptor = Descriptor::from_sddl(sddl)?;
        let mut attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.as_ptr(),
            bInheritHandle: 0,
        };
        let mut options = ServerOptions::new();
        options
            .first_pipe_instance(true)
            .max_instances(1)
            .reject_remote_clients(true)
            .access_inbound(!to_child)
            .access_outbound(to_child);
        // SAFETY: `attributes` is valid and its descriptor lives past the call, which copies it.
        let server = unsafe {
            options.create_with_security_attributes_raw(name, (&raw mut attributes).cast())
        }?;
        let access = if to_child {
            GENERIC_READ
        } else {
            GENERIC_WRITE
        };
        let path = wide(name);
        // SAFETY: `path` is NUL-terminated; no security attributes (so the handle is not
        // inheritable); a synchronous open of an existing pipe.
        let client = unsafe {
            CreateFileW(
                path.as_ptr(),
                access,
                0,
                ptr::null(),
                OPEN_EXISTING,
                0,
                ptr::null_mut(),
            )
        };
        if client == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok((server, Handle(client)))
    }
}

/// The only variables the worker's environment holds. An AppContainer launch rewrites the folder
/// variables to the container's own folders (under `%LOCALAPPDATA%\Packages\<name>\AC`) and
/// fails with `ERROR_ENVVAR_NOT_FOUND` when the block lacks them, so an empty block no
/// longer works. They name folders, not secrets; nothing else of the daemon's is passed.
pub const CONTAINER_VARIABLES: [&str; 5] =
    ["APPDATA", "LOCALAPPDATA", "TEMP", "TMP", "USERPROFILE"];

/// The daemon's values of [`CONTAINER_VARIABLES`], as an environment block.
fn container_environment() -> Vec<u16> {
    let variables: Vec<(OsString, OsString)> = CONTAINER_VARIABLES
        .iter()
        .filter_map(|name| Some((OsString::from(name), std::env::var_os(name)?)))
        .collect();
    environment_block(&variables)
}

/// A Unicode environment block: `variables` sorted by name, each `NAME=value` NUL-terminated, then
/// a final NUL.
fn environment_block(variables: &[(OsString, OsString)]) -> Vec<u16> {
    let mut sorted: Vec<&(OsString, OsString)> = variables.iter().collect();
    sorted.sort_by_key(|(name, _)| name.to_ascii_uppercase());
    let mut block: Vec<u16> = Vec::new();
    for (name, value) in sorted {
        let mut entry = name.clone();
        entry.push("=");
        entry.push(value);
        block.extend(wide(entry));
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    block
}

/// Step 6: `CreateProcessAsUserW` in the AppContainer, suspended, inheriting nothing but listed
/// standard handles.
fn create_suspended(launch: &ConfinedLaunch<'_>) -> io::Result<PROCESS_INFORMATION> {
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: launch.access.as_ptr(),
        bInheritHandle: 0,
    };
    let mut held: Vec<SID_AND_ATTRIBUTES> = launch
        .capabilities
        .iter()
        .map(|sid| SID_AND_ATTRIBUTES {
            Sid: sid.as_psid(),
            Attributes: SE_GROUP_ENABLED,
        })
        .collect();
    let capabilities = SECURITY_CAPABILITIES {
        AppContainerSid: launch.container.as_psid(),
        Capabilities: if held.is_empty() {
            ptr::null_mut()
        } else {
            held.as_mut_ptr()
        },
        CapabilityCount: held.len() as u32,
        Reserved: 0,
    };
    let inherited: Option<[HANDLE; 3]> = match &launch.stdio {
        ChildStdio::Written(_) => None,
        ChildStdio::Listed(ends) => Some([ends[0].0, ends[1].0, ends[2].0]),
    };
    let count = if inherited.is_some() { 2 } else { 1 };
    let mut size = 0_usize;
    // SAFETY: a size query with no list.
    unsafe { InitializeProcThreadAttributeList(ptr::null_mut(), count, 0, &raw mut size) };
    if size == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut list = vec![0_u64; size.div_ceil(8)];
    let list_ptr = list.as_mut_ptr().cast::<c_void>();
    // SAFETY: `list` holds `size` bytes, aligned.
    if unsafe { InitializeProcThreadAttributeList(list_ptr, count, 0, &raw mut size) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let result = (|| {
        let set = |attribute: u32, value: *const c_void, bytes: usize| {
            // SAFETY: the list was initialized for `count` attributes; `value` points to `bytes`
            // bytes of a local of this function, which outlives the list's use, as do the SIDs and
            // handles it names.
            if unsafe {
                UpdateProcThreadAttribute(
                    list_ptr,
                    0,
                    attribute as usize,
                    value,
                    bytes,
                    ptr::null_mut(),
                    ptr::null(),
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        };
        set(
            PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
            (&raw const capabilities).cast(),
            size_of::<SECURITY_CAPABILITIES>(),
        )?;
        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.lpAttributeList = list_ptr;
        if let Some(handles) = &inherited {
            set(
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
                handles.as_ptr().cast(),
                size_of_val(handles),
            )?;
            startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            startup.StartupInfo.hStdInput = handles[0];
            startup.StartupInfo.hStdOutput = handles[1];
            startup.StartupInfo.hStdError = handles[2];
        }
        let mut flags =
            CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT;
        if launch.detached {
            flags |= DETACHED_PROCESS;
        }
        let application = wide(launch.program);
        let mut command = wide(launch.command);
        let folder = wide(launch.folder);
        let mut info = PROCESS_INFORMATION::default();
        // SAFETY: every pointer is valid and outlives the call (`attributes` and the descriptor
        // it points to included); `command` is writable as the call requires; the environment block
        // ends with an empty string; handles are inherited only with the handle list set above.
        let created = unsafe {
            CreateProcessAsUserW(
                launch.token.0,
                application.as_ptr(),
                command.as_mut_ptr(),
                &raw const attributes,
                &raw const attributes,
                i32::from(inherited.is_some()),
                flags,
                launch.environment.as_ptr().cast(),
                folder.as_ptr(),
                (&raw const startup).cast(),
                &raw mut info,
            )
        };
        if created == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(info)
    })();
    // SAFETY: the list was initialized above and is deleted once.
    unsafe { DeleteProcThreadAttributeList(list_ptr) };
    result
}

/// Step 8: duplicates `ends` (stdin, stdout, stderr) into the suspended `process` and writes their
/// values into its process parameters' `StandardInput`, `StandardOutput` and `StandardError`,
/// which `GetStdHandle` (and so Rust's standard streams) reads.
///
/// `RTL_USER_PROCESS_PARAMETERS` is documented only in part: the three handles are the third to
/// fifth pointer-sized fields of its `Reserved2`, after `ConsoleHandle` and `ConsoleFlags`, on
/// every Windows version since NT. `CreateProcess` has built the structure in the child before it
/// returns, and the child reads it only once it runs.
fn give_standard_handles(process: HANDLE, ends: &[Handle; 3]) -> io::Result<()> {
    let mut values: [HANDLE; 3] = [ptr::null_mut(); 3];
    for (end, value) in ends.iter().zip(values.iter_mut()) {
        // SAFETY: `end` is a handle this process owns; `process` is the child, opened with every
        // access by its creation; `value` is a valid out-pointer. The copy is not inheritable.
        if unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                end.0,
                process,
                value,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
    }

    // SAFETY: an all-zero PROCESS_BASIC_INFORMATION is a valid value to be overwritten.
    let mut basic: PROCESS_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    let mut returned = 0_u32;
    // SAFETY: `basic` is the structure the class names, with its size; valid out-pointers.
    let status = unsafe {
        NtQueryInformationProcess(
            process,
            ProcessBasicInformation,
            (&raw mut basic).cast(),
            size_of::<PROCESS_BASIC_INFORMATION>() as u32,
            &raw mut returned,
        )
    };
    if status < 0 {
        return Err(io::Error::other(format!(
            "NtQueryInformationProcess: {status:#x}"
        )));
    }
    let peb = basic.PebBaseAddress.cast::<u8>();
    let mut parameters: *mut RTL_USER_PROCESS_PARAMETERS = ptr::null_mut();
    read_child(
        process,
        peb.wrapping_add(offset_of!(PEB, ProcessParameters)),
        &mut parameters,
    )?;
    if parameters.is_null() {
        return Err(io::Error::other("the child has no process parameters"));
    }
    let parameters = parameters.cast::<u8>();
    // `MaximumLength` and `Length`, the first two fields: the structure must reach the handles.
    let mut lengths = [0_u32; 2];
    read_child(process, parameters, &mut lengths)?;
    let standard = offset_of!(RTL_USER_PROCESS_PARAMETERS, Reserved2) + 2 * size_of::<HANDLE>();
    if (lengths[1] as usize) < standard + size_of_val(&values) {
        return Err(io::Error::other(format!(
            "the child's process parameters are {} bytes, too short to hold its standard handles",
            lengths[1]
        )));
    }
    let mut written = 0_usize;
    // SAFETY: the three handle fields inside the child's parameters, checked above to lie within
    // the structure; `values` is valid for its size; the child is suspended.
    if unsafe {
        WriteProcessMemory(
            process,
            parameters.wrapping_add(standard).cast(),
            values.as_ptr().cast(),
            size_of_val(&values),
            &raw mut written,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    if written != size_of_val(&values) {
        return Err(io::Error::other(
            "the standard handles were written in part",
        ));
    }
    Ok(())
}

/// Reads a `T` from `address` in the child `process`.
fn read_child<T: Copy>(process: HANDLE, address: *const u8, value: &mut T) -> io::Result<()> {
    let mut read = 0_usize;
    // SAFETY: `value` is valid for writes of its size; the call checks `address` in the child.
    if unsafe {
        ReadProcessMemory(
            process,
            address.cast(),
            std::ptr::from_mut(value).cast(),
            size_of::<T>(),
            &raw mut read,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    if read != size_of::<T>() {
        return Err(io::Error::other("a short read of the child's memory"));
    }
    Ok(())
}

/// The command line of `program` with `args`, each quoted the way the C runtime parses it back.
#[must_use]
pub fn command_line(program: &Path, args: &[OsString]) -> String {
    let mut command = quote(program.as_os_str());
    for arg in args {
        command.push(' ');
        command.push_str(&quote(arg));
    }
    command
}

/// Quotes one command-line argument the way the C runtime parses it back.
fn quote(arg: &OsStr) -> String {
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
mod tests;
mod token;

use token::{low_token, owner_only, restrict_default_dacl};
