//! Job Objects: one per server and one per worker (nested in the server's).

use std::io;
use std::os::windows::io::{FromRawHandle, OwnedHandle};

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::JobObjects::{
    CreateJobObjectW, JOB_OBJECT_LIMIT, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
    JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION, JOB_OBJECT_LIMIT_JOB_MEMORY,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_LIMIT_PROCESS_MEMORY,
    JOB_OBJECT_LIMIT_PROCESS_TIME, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
    JOBOBJECT_BASIC_UI_RESTRICTIONS, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectBasicAccountingInformation, JobObjectBasicUIRestrictions,
    JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
    TerminateJobObject,
};
use windows_sys::Win32::System::SystemServices::JOB_OBJECT_UILIMIT_ALL;

use super::{os_error, raw};

/// What a job limits. Every job also kills its processes when its last handle closes and shows no
/// error report for a crashed process (no Windows Error Reporting dump of the worker's memory).
/// It takes away every UI right too, unless it is `nested` in an outer job that does.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct JobLimits {
    /// The most processes alive in the job and the jobs nested in it.
    pub active_processes: Option<u32>,
    /// The most committed bytes of one process.
    pub process_memory: Option<usize>,
    /// The most committed bytes of all the job's processes together.
    pub job_memory: Option<usize>,
    /// The most user-mode CPU time of one process, in 100 ns ticks. Windows checks it only now
    /// and then and counts no kernel time, so it is a backstop behind a poll.
    pub user_time_ticks: Option<i64>,
    /// The job is created to be nested in another one (the server's) that has the UI restrictions.
    /// The job then sets none of its own: `AssignProcessToJobObject` refuses with
    /// `ERROR_NOT_SUPPORTED` to nest a job with UI restrictions in another that has them. The
    /// outer job's restrictions still bind the nested job's process, though Microsoft's
    /// documentation does not say so (checked by hand outside a container on Windows 11).
    pub nested: bool,
}

/// A Job Object. Closing the last handle kills every process in it.
#[derive(Debug)]
pub struct Job(OwnedHandle);

impl Job {
    /// A new job with `limits`.
    pub fn create(limits: JobLimits) -> io::Result<Job> {
        // SAFETY: both arguments are null (no security attributes, no name), so the call reads
        // no memory; it returns a new handle or null.
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(os_error("CreateJobObjectW"));
        }
        // SAFETY: `handle` is a new job handle nothing else owns.
        let job = Job(unsafe { OwnedHandle::from_raw_handle(handle) });
        job.set_limits(limits)?;
        let restrictions = JOBOBJECT_BASIC_UI_RESTRICTIONS {
            UIRestrictionsClass: if limits.nested {
                0
            } else {
                JOB_OBJECT_UILIMIT_ALL
            },
        };
        // SAFETY: the pointer and size describe one live `JOBOBJECT_BASIC_UI_RESTRICTIONS`, and
        // the information class names that structure.
        let ok = unsafe {
            SetInformationJobObject(
                raw(&job.0),
                JobObjectBasicUIRestrictions,
                std::ptr::from_ref(&restrictions).cast(),
                size_of::<JOBOBJECT_BASIC_UI_RESTRICTIONS>() as u32,
            )
        };
        if ok == 0 {
            return Err(os_error("SetInformationJobObject (UI restrictions)"));
        }
        Ok(job)
    }

    pub(super) fn raw(&self) -> HANDLE {
        raw(&self.0)
    }

    /// Sets the job's limits to exactly `limits` (the always-on ones stay).
    pub fn set_limits(&self, limits: JobLimits) -> io::Result<()> {
        // SAFETY: an all-zero `JOBOBJECT_EXTENDED_LIMIT_INFORMATION` is a valid value (plain
        // integers).
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        let mut flags: JOB_OBJECT_LIMIT =
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
        if let Some(count) = limits.active_processes {
            flags |= JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
            info.BasicLimitInformation.ActiveProcessLimit = count;
        }
        if let Some(bytes) = limits.process_memory {
            flags |= JOB_OBJECT_LIMIT_PROCESS_MEMORY;
            info.ProcessMemoryLimit = bytes;
        }
        if let Some(bytes) = limits.job_memory {
            flags |= JOB_OBJECT_LIMIT_JOB_MEMORY;
            info.JobMemoryLimit = bytes;
        }
        if let Some(ticks) = limits.user_time_ticks {
            flags |= JOB_OBJECT_LIMIT_PROCESS_TIME;
            info.BasicLimitInformation.PerProcessUserTimeLimit = ticks;
        }
        info.BasicLimitInformation.LimitFlags = flags;
        // SAFETY: the pointer and size describe one live extended-limit structure, and the
        // information class names that structure.
        let ok = unsafe {
            SetInformationJobObject(
                self.raw(),
                JobObjectExtendedLimitInformation,
                std::ptr::from_ref(&info).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if ok == 0 {
            return Err(os_error("SetInformationJobObject (limits)"));
        }
        Ok(())
    }

    fn extended(&self) -> io::Result<JOBOBJECT_EXTENDED_LIMIT_INFORMATION> {
        // SAFETY: an all-zero value is valid (plain integers); the call fills it.
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: the pointer and size describe one live extended-limit structure, the class
        // names it, and the return-length pointer may be null.
        let ok = unsafe {
            QueryInformationJobObject(
                self.raw(),
                JobObjectExtendedLimitInformation,
                std::ptr::from_mut(&mut info).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(os_error("QueryInformationJobObject (limits)"));
        }
        Ok(info)
    }

    /// The limit flags the job has (`JOB_OBJECT_LIMIT_*`).
    pub fn limit_flags(&self) -> io::Result<u32> {
        Ok(self.extended()?.BasicLimitInformation.LimitFlags)
    }

    /// The most committed bytes any one process of the job has used.
    pub fn peak_process_memory(&self) -> io::Result<usize> {
        Ok(self.extended()?.PeakProcessMemoryUsed)
    }

    /// How many processes are alive in the job (nested jobs included).
    pub fn active_processes(&self) -> io::Result<u32> {
        // SAFETY: an all-zero value is valid (plain integers); the call fills it.
        let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: the pointer and size describe one live accounting structure, the class names
        // it, and the return-length pointer may be null.
        let ok = unsafe {
            QueryInformationJobObject(
                self.raw(),
                JobObjectBasicAccountingInformation,
                std::ptr::from_mut(&mut info).cast(),
                size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(os_error("QueryInformationJobObject (accounting)"));
        }
        Ok(info.ActiveProcesses)
    }

    /// Terminates every process in the job with `code`.
    pub fn terminate(&self, code: u32) -> io::Result<()> {
        // SAFETY: the handle is a valid job handle for the whole call; `code` is a plain value.
        if unsafe { TerminateJobObject(self.raw(), code) } == 0 {
            return Err(os_error("TerminateJobObject"));
        }
        Ok(())
    }

    /// Assigns an already running process to the job, as the confine tests start a probe
    /// outside an AppContainer. Test support only.
    #[cfg(feature = "test-support")]
    pub fn assign_process(
        &self,
        process: &impl std::os::windows::io::AsRawHandle,
    ) -> io::Result<()> {
        use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
        // SAFETY: both handles are valid for the whole call.
        if unsafe { AssignProcessToJobObject(self.raw(), process.as_raw_handle()) } == 0 {
            return Err(os_error("AssignProcessToJobObject"));
        }
        Ok(())
    }
}
