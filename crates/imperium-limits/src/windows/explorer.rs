//! Which process is the Windows shell's program.

use std::{
    ffi::OsString,
    io,
    os::windows::ffi::OsStringExt as _,
    path::{Path, PathBuf},
};

use windows_sys::Win32::System::{
    SystemInformation::GetSystemWindowsDirectoryW,
    Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    },
};

use super::{Handle, check};

/// The longest path Windows gives, in UTF-16 units.
const MAX_PATH_UNITS: usize = 32_768;

/// Whether `process` runs `explorer.exe` from the Windows folder. Both paths come from the kernel
/// and the system, not from an environment or the process's own memory, so a copy or another
/// program under that name is not taken for it. False when the process cannot be read.
#[must_use]
pub fn is_explorer(process: u32) -> bool {
    let (Ok(program), Ok(windows)) = (program_of(process), windows_folder()) else {
        return false;
    };
    is_explorer_in(&windows, &program)
}

fn is_explorer_in(windows: &Path, program: &Path) -> bool {
    program
        .as_os_str()
        .eq_ignore_ascii_case(windows.join("explorer.exe"))
}

fn path_from(units: &[u16]) -> PathBuf {
    OsString::from_wide(units).into()
}

fn program_of(process: u32) -> io::Result<PathBuf> {
    // SAFETY: opens a query handle, owned below.
    let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process) };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    let process = Handle(raw);
    let mut path = vec![0; MAX_PATH_UNITS];
    let mut length = MAX_PATH_UNITS as u32;
    // SAFETY: an open handle, and a buffer of `length` units that outlives the call.
    check(unsafe {
        QueryFullProcessImageNameW(
            process.0,
            PROCESS_NAME_WIN32,
            path.as_mut_ptr(),
            &raw mut length,
        )
    })?;
    Ok(path_from(&path[..length as usize]))
}

fn windows_folder() -> io::Result<PathBuf> {
    let mut path = vec![0; MAX_PATH_UNITS];
    // SAFETY: a buffer of the length given that outlives the call.
    let length = unsafe { GetSystemWindowsDirectoryW(path.as_mut_ptr(), MAX_PATH_UNITS as u32) };
    match length as usize {
        0 => Err(io::Error::last_os_error()),
        length if length < MAX_PATH_UNITS => Ok(path_from(&path[..length])),
        _ => Err(io::Error::other("the Windows folder's path is too long")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_windows_folders_own_explorer_counts() {
        let windows = windows_folder().unwrap();
        assert!(windows.join("explorer.exe").is_file());
        assert!(is_explorer_in(&windows, &windows.join("Explorer.EXE")));
        assert!(!is_explorer_in(&windows, &windows.join("notepad.exe")));
        let copy = std::env::temp_dir().join("explorer.exe");
        assert!(!is_explorer_in(&windows, &copy));
    }

    #[test]
    fn a_process_is_known_by_its_real_program() {
        let me = std::process::id();
        let program = program_of(me).unwrap();
        assert_eq!(
            program.file_name(),
            std::env::current_exe().unwrap().file_name()
        );
        assert!(!is_explorer(me));
        // Process ids are multiples of four, so 1 is never a process.
        assert!(!is_explorer(1));
    }
}
