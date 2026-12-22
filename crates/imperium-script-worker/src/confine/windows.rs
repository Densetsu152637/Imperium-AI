//! Windows: the daemon confines the worker at launch: it starts it suspended with a
//! restricted, Low-integrity token in an AppContainer, puts it in a job object and only then lets
//! it run (`imperium_script`'s Windows launch). A process cannot lower or jail itself as reliably,
//! so the worker's own part is a check that this happened: it refuses to read a program unless its
//! token is at Low integrity or below, holds no privilege but `SeChangeNotifyPrivilege` (bypass
//! traverse checking, which the launch keeps), is an AppContainer token with no capability, and it
//! runs inside a job with the launch's limits. Being in some job proves nothing: a process
//! inherits its parent's, and a terminal, a service or a CI runner often puts the daemon in one.
//! Started any other way (by hand, or by a launch that skipped a step) it fails closed.
//!
//! Reading the token and the job status needs Win32 calls, so this module, and only this one in
//! the worker, allows `unsafe`.
#![allow(unsafe_code)]

use std::{ffi::c_void, mem, ptr};

use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE},
    Security::{
        GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, LUID_AND_ATTRIBUTES,
        TOKEN_GROUPS, TOKEN_MANDATORY_LABEL, TOKEN_PRIVILEGES, TOKEN_QUERY, TokenCapabilities,
        TokenIntegrityLevel, TokenIsAppContainer, TokenPrivileges,
    },
    System::{
        JobObjects::{
            IsProcessInJob, JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_BREAKAWAY_OK,
            JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOB_OBJECT_LIMIT_PROCESS_MEMORY, JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            QueryInformationJobObject,
        },
        Threading::{GetCurrentProcess, OpenProcessToken},
    },
};

use super::{ConfineError, Report, Settings, forced};

/// `SECURITY_MANDATORY_LOW_RID`.
const LOW_RID: u32 = 0x1000;

/// The locally unique id of `SeChangeNotifyPrivilege` (`SE_CHANGE_NOTIFY_PRIVILEGE`).
const CHANGE_NOTIFY_LUID: u32 = 23;

pub(super) fn apply(settings: &Settings) -> Result<Report, ConfineError> {
    let mut report = Report::default();

    forced(settings, "integrity")?;
    let token = Token::open().map_err(|err| ConfineError::new("integrity", err))?;
    let rid = token
        .integrity_rid()
        .map_err(|err| ConfineError::new("integrity", err))?;
    if rid > LOW_RID {
        return Err(ConfineError::new(
            "integrity",
            format!(
                "the worker runs at integrity level {rid:#x}, above Low; only the daemon's \
                 confined launch may start it"
            ),
        ));
    }
    report.applied.push(format!("integrity={rid:#x}"));

    forced(settings, "privileges")?;
    let privileges = token
        .privileges()
        .map_err(|err| ConfineError::new("privileges", err))?;
    let others = privileges
        .iter()
        .filter(|entry| !(entry.Luid.LowPart == CHANGE_NOTIFY_LUID && entry.Luid.HighPart == 0))
        .count();
    if others != 0 {
        return Err(ConfineError::new(
            "privileges",
            format!(
                "the worker's token holds {others} privileges besides SeChangeNotifyPrivilege; \
                 it must hold none"
            ),
        ));
    }
    report
        .applied
        .push("privileges=change-notify-only".to_owned());

    forced(settings, "appcontainer")?;
    let container = token
        .is_app_container()
        .map_err(|err| ConfineError::new("appcontainer", err))?;
    if !container {
        return Err(ConfineError::new(
            "appcontainer",
            "the worker's token is not an AppContainer token; only the daemon's confined launch \
             may start it",
        ));
    }
    let capabilities = token
        .capability_count()
        .map_err(|err| ConfineError::new("appcontainer", err))?;
    if capabilities != 0 {
        return Err(ConfineError::new(
            "appcontainer",
            format!(
                "the worker's AppContainer token holds {capabilities} capabilities; it must hold \
                 none"
            ),
        ));
    }
    report.applied.push("appcontainer=yes".to_owned());
    report.applied.push("capabilities=0".to_owned());

    forced(settings, "job")?;
    let mut in_job = 0;
    // SAFETY: the pseudo-handle of the current process, no job handle (any job), and a valid
    // out-pointer.
    if unsafe { IsProcessInJob(GetCurrentProcess(), ptr::null_mut(), &raw mut in_job) } == 0 {
        return Err(ConfineError::new("job", std::io::Error::last_os_error()));
    }
    if in_job == 0 {
        return Err(ConfineError::new(
            "job",
            "the worker is not in a job object; only the daemon's confined launch may start it",
        ));
    }
    let limits = job_limits().map_err(|err| ConfineError::new("job", err))?;
    check_job(&limits, settings.memory_limit_bytes)
        .map_err(|reason| ConfineError::new("job", reason))?;
    report.applied.push("job=yes".to_owned());
    Ok(report)
}

/// The limits of the job this process was put in last (with nested jobs, the innermost).
fn job_limits() -> std::io::Result<JOBOBJECT_EXTENDED_LIMIT_INFORMATION> {
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    // SAFETY: no job handle (the job of this process), the structure the class names with its
    // size, and no length out-pointer.
    let queried = unsafe {
        QueryInformationJobObject(
            ptr::null_mut(),
            JobObjectExtendedLimitInformation,
            (&raw mut limits).cast(),
            mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ptr::null_mut(),
        )
    };
    if queried == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(limits)
}

/// Whether `limits` are those the daemon's launch gives the worker's job: one process, a memory
/// limit of at most `memory_limit_bytes`, killed with the job and on an unhandled exception, and
/// no way out of it. The error names what is missing.
fn check_job(
    limits: &JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    memory_limit_bytes: u64,
) -> Result<(), String> {
    let flags = limits.BasicLimitInformation.LimitFlags;
    let one_process = flags & JOB_OBJECT_LIMIT_ACTIVE_PROCESS != 0
        && limits.BasicLimitInformation.ActiveProcessLimit == 1;
    let memory = flags & JOB_OBJECT_LIMIT_PROCESS_MEMORY != 0
        && limits.ProcessMemoryLimit as u64 <= memory_limit_bytes;
    let missing = [
        (one_process, "a limit of one process"),
        (memory, "the program's memory limit"),
        (
            flags & JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE != 0,
            "kill on close",
        ),
        (
            flags & JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION != 0,
            "death on an unhandled exception",
        ),
        (
            flags & (JOB_OBJECT_LIMIT_BREAKAWAY_OK | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK) == 0,
            "a ban on breaking away",
        ),
    ]
    .into_iter()
    .find_map(|(held, what)| (!held).then_some(what));
    missing.map_or(Ok(()), |what| {
        Err(format!(
            "the worker's job lacks {what}; only the daemon's confined launch may start it"
        ))
    })
}

/// The process's own token, closed on drop.
struct Token(HANDLE);

impl Token {
    fn open() -> std::io::Result<Self> {
        let mut handle: HANDLE = ptr::null_mut();
        // SAFETY: the pseudo-handle of the current process and a valid out-pointer.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut handle) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(Self(handle))
    }

    /// The token's information of class `class`, as bytes aligned for the structure it holds.
    fn information(&self, class: i32) -> std::io::Result<Vec<u64>> {
        let mut needed = 0_u32;
        // SAFETY: a size query: no buffer, a valid out-pointer for the size.
        unsafe { GetTokenInformation(self.0, class, ptr::null_mut(), 0, &raw mut needed) };
        if needed == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut buffer = vec![0_u64; (needed as usize).div_ceil(mem::size_of::<u64>())];
        // SAFETY: `buffer` holds at least `needed` bytes, 8-byte aligned.
        let ok = unsafe {
            GetTokenInformation(
                self.0,
                class,
                buffer.as_mut_ptr().cast::<c_void>(),
                needed,
                &raw mut needed,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(buffer)
    }

    /// The last sub-authority of the token's integrity SID: its mandatory level.
    fn integrity_rid(&self) -> std::io::Result<u32> {
        let buffer = self.information(TokenIntegrityLevel)?;
        // SAFETY: the buffer holds a TOKEN_MANDATORY_LABEL whose SID points into the same
        // buffer, which outlives these reads.
        unsafe {
            let label = &*buffer.as_ptr().cast::<TOKEN_MANDATORY_LABEL>();
            let sid = label.Label.Sid;
            let count = *GetSidSubAuthorityCount(sid);
            if count == 0 {
                return Err(std::io::Error::other("the integrity SID has no level"));
            }
            Ok(*GetSidSubAuthority(sid, u32::from(count) - 1))
        }
    }

    fn privileges(&self) -> std::io::Result<Vec<LUID_AND_ATTRIBUTES>> {
        let buffer = self.information(TokenPrivileges)?;
        // SAFETY: the buffer holds a TOKEN_PRIVILEGES: a count, then that many entries, all
        // inside the buffer.
        Ok(unsafe {
            let privileges = buffer.as_ptr().cast::<TOKEN_PRIVILEGES>();
            let count = (*privileges).PrivilegeCount as usize;
            std::slice::from_raw_parts(
                (&raw const (*privileges).Privileges).cast::<LUID_AND_ATTRIBUTES>(),
                count,
            )
            .to_vec()
        })
    }

    /// How many capability SIDs the token holds (`TokenCapabilities`).
    fn capability_count(&self) -> std::io::Result<u32> {
        let buffer = self.information(TokenCapabilities)?;
        // SAFETY: the buffer holds a TOKEN_GROUPS, which starts with its count.
        Ok(unsafe { (*buffer.as_ptr().cast::<TOKEN_GROUPS>()).GroupCount })
    }

    fn is_app_container(&self) -> std::io::Result<bool> {
        let buffer = self.information(TokenIsAppContainer)?;
        // SAFETY: the buffer holds the class's DWORD.
        Ok(unsafe { *buffer.as_ptr().cast::<u32>() } != 0)
    }
}

impl Drop for Token {
    fn drop(&mut self) {
        // SAFETY: a handle this struct opened and owns.
        unsafe { CloseHandle(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MEMORY: u64 = 128 * 1024 * 1024;

    /// The limits the daemon's launch sets for a program whose backstop is [`MEMORY`].
    fn launched() -> JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_PROCESS_MEMORY
            | JOB_OBJECT_LIMIT_ACTIVE_PROCESS
            | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
            | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
        limits.BasicLimitInformation.ActiveProcessLimit = 1;
        limits.ProcessMemoryLimit = MEMORY as usize;
        limits
    }

    #[test]
    fn the_launchs_own_job_is_accepted() {
        assert_eq!(check_job(&launched(), MEMORY), Ok(()));
    }

    /// The job a worker inherits when the launch did not assign its own: a terminal's or a
    /// service's, which kills its processes on close at most.
    #[test]
    fn an_inherited_job_is_refused() {
        let mut inherited = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        assert!(check_job(&inherited, MEMORY).is_err());
        inherited.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let reason = check_job(&inherited, MEMORY).unwrap_err();
        assert!(reason.contains("one process"), "{reason}");
    }

    #[test]
    fn a_job_without_any_one_of_the_launchs_limits_is_refused() {
        for flag in [
            JOB_OBJECT_LIMIT_PROCESS_MEMORY,
            JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION,
        ] {
            let mut limits = launched();
            limits.BasicLimitInformation.LimitFlags &= !flag;
            assert!(check_job(&limits, MEMORY).is_err(), "without {flag:#x}");
        }
        for flag in [
            JOB_OBJECT_LIMIT_BREAKAWAY_OK,
            JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK,
        ] {
            let mut limits = launched();
            limits.BasicLimitInformation.LimitFlags |= flag;
            assert!(check_job(&limits, MEMORY).is_err(), "with {flag:#x}");
        }
        let mut two = launched();
        two.BasicLimitInformation.ActiveProcessLimit = 2;
        assert!(check_job(&two, MEMORY).is_err());
        assert!(check_job(&launched(), MEMORY - 1).is_err());
    }
}
