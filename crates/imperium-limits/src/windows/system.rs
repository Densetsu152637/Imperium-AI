//! What Windows says of a process that another of the user's may not open: which one a
//! service runs in, which system program a process is, and when it was created.

use std::{ffi::OsString, io, os::windows::ffi::OsStringExt as _, ptr};

use windows_sys::{
    Wdk::System::SystemInformation::NtQuerySystemInformation,
    Win32::{
        Foundation::{STATUS_INFO_LENGTH_MISMATCH, UNICODE_STRING},
        Storage::FileSystem::QueryDosDeviceW,
        System::{
            Services::{
                CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatusEx, SC_HANDLE,
                SC_MANAGER_CONNECT, SC_STATUS_PROCESS_INFO, SERVICE_QUERY_STATUS,
                SERVICE_STATUS_PROCESS,
            },
            SystemInformation::GetSystemWindowsDirectoryW,
        },
    },
};

use super::agent::wide;

/// `SystemProcessInformation`: every process with its creation time.
const PROCESS_LIST: i32 = 5;
/// `SystemProcessIdInformation`: one process's program, without opening it.
const PROCESS_IMAGE: i32 = 88;
/// The longest path Windows gives, in UTF-16 units.
const MAX_PATH_UNITS: usize = 32_767;
/// Seconds from 1601, where Windows counts from, to 1970.
const UNIX_EPOCH_SECS: u64 = 11_644_473_600;

struct Service(SC_HANDLE);

impl Drop for Service {
    fn drop(&mut self) {
        // SAFETY: an open handle of the service manager's, closed once.
        unsafe { CloseServiceHandle(self.0) };
    }
}

fn opened(handle: SC_HANDLE) -> io::Result<Service> {
    if handle.is_null() {
        Err(io::Error::last_os_error())
    } else {
        Ok(Service(handle))
    }
}

/// The process the service `name` runs in, from the service manager; `None` while it is stopped.
///
/// # Errors
/// The service manager or the service cannot be asked.
pub fn service_process(name: &str) -> io::Result<Option<u32>> {
    let name = wide(name);
    // SAFETY: the local machine's manager; no other pointer is passed.
    let manager = opened(unsafe { OpenSCManagerW(ptr::null(), ptr::null(), SC_MANAGER_CONNECT) })?;
    // SAFETY: an open manager and a NUL-terminated name that outlives the call.
    let service = opened(unsafe { OpenServiceW(manager.0, name.as_ptr(), SERVICE_QUERY_STATUS) })?;
    let mut status = SERVICE_STATUS_PROCESS::default();
    let mut needed = 0;
    // SAFETY: the buffer is the structure this level writes, of the size passed.
    let ok = unsafe {
        QueryServiceStatusEx(
            service.0,
            SC_STATUS_PROCESS_INFO,
            (&raw mut status).cast(),
            size_of::<SERVICE_STATUS_PROCESS>() as u32,
            &raw mut needed,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((status.dwProcessId != 0).then_some(status.dwProcessId))
}

/// `SYSTEM_PROCESS_ID_INFORMATION`.
#[repr(C)]
struct ProcessImage {
    process: usize,
    image: UNICODE_STRING,
}

/// The program of `process` as the kernel names it (`\\Device\\…`).
fn image_of(process: u32) -> Option<OsString> {
    let mut units = vec![0_u16; MAX_PATH_UNITS];
    let mut asked = ProcessImage {
        process: process as usize,
        image: UNICODE_STRING {
            Length: 0,
            MaximumLength: (MAX_PATH_UNITS * 2) as u16,
            Buffer: units.as_mut_ptr(),
        },
    };
    // SAFETY: the structure this class reads and writes, whose buffer outlives the call.
    let status = unsafe {
        NtQuerySystemInformation(
            PROCESS_IMAGE,
            (&raw mut asked).cast(),
            size_of::<ProcessImage>() as u32,
            ptr::null_mut(),
        )
    };
    let length = usize::from(asked.image.Length) / 2;
    (status >= 0 && length > 0).then(|| OsString::from_wide(&units[..length]))
}

/// The Windows folder's system folder as the kernel names it.
fn system_folder() -> Option<OsString> {
    let mut windows = [0_u16; 260];
    // SAFETY: the buffer holds the length passed.
    let length = unsafe { GetSystemWindowsDirectoryW(windows.as_mut_ptr(), windows.len() as u32) };
    let windows = windows
        .get(..length as usize)
        .filter(|path| path.len() > 2)?;
    let (drive, rest) = windows.split_at(2);
    let drive: Vec<u16> = drive.iter().copied().chain([0]).collect();
    let mut device = [0_u16; 1024];
    // SAFETY: a NUL-terminated drive name and a buffer of the length passed.
    let written =
        unsafe { QueryDosDeviceW(drive.as_ptr(), device.as_mut_ptr(), device.len() as u32) };
    if written == 0 {
        return None;
    }
    let end = device.iter().position(|&unit| unit == 0)?;
    let mut folder = OsString::from_wide(&device[..end]);
    folder.push(OsString::from_wide(rest));
    folder.push("\\System32");
    Some(folder)
}

/// Whether `process` runs the program `name` from the system folder, as the kernel tells it: a
/// copy under that name elsewhere is not taken for it. False when it cannot be told.
#[must_use]
pub fn is_system_program(process: u32, name: &str) -> bool {
    let (Some(image), Some(mut wanted)) = (image_of(process), system_folder()) else {
        return false;
    };
    wanted.push("\\");
    wanted.push(name);
    image.eq_ignore_ascii_case(wanted)
}

/// When `process` was created, in seconds since 1970, whether or not it can be opened.
#[must_use]
pub fn process_created(process: u32) -> Option<u64> {
    let mut size = 1 << 20;
    // Each entry: the offset to the next (u32) first, the creation time at 32 and the process id
    // at 80 (64-bit Windows).
    let list = loop {
        let mut list = vec![0_u64; size / 8];
        let mut needed = 0_u32;
        // SAFETY: the buffer is aligned and of the length passed.
        let status = unsafe {
            NtQuerySystemInformation(
                PROCESS_LIST,
                list.as_mut_ptr().cast(),
                (list.len() * 8) as u32,
                &raw mut needed,
            )
        };
        if status == STATUS_INFO_LENGTH_MISMATCH && size < 1 << 27 {
            size = (needed as usize + (1 << 16)).max(size * 2);
            continue;
        }
        if status < 0 {
            return None;
        }
        break list;
    };
    let mut at = 0;
    loop {
        let entry = list.get(at..at + 11)?;
        if entry[10] == u64::from(process) {
            return (entry[4] / 10_000_000).checked_sub(UNIX_EPOCH_SECS);
        }
        let next = (entry[0] & u64::from(u32::MAX)) as usize;
        if next == 0 {
            return None;
        }
        at += next / 8;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The process whose parent is nobody the user can open: the service manager is found through
    /// the service it runs, and told from this test.
    #[test]
    fn a_system_program_and_a_service_are_told_without_opening_them() {
        let scheduler = service_process("Schedule").unwrap().expect("running");
        assert!(is_system_program(scheduler, "svchost.exe"));
        assert!(!is_system_program(scheduler, "services.exe"));
        let me = std::process::id();
        assert!(!is_system_program(me, "services.exe"));
        let created = process_created(scheduler).unwrap();
        assert!(created > 0 && created <= process_created(me).unwrap());
    }
}
