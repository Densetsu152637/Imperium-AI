//! Known folders from `SHGetKnownFolderPath`, through this crate's own `windows-sys`.
//!
//! `dirs_sys::known_folder` takes a GUID type from whichever `windows-sys` version `dirs-sys`
//! resolves to (it accepts any `>= 0.59`), so a lockfile re-resolve can split the two versions and
//! break the build. Calling the API here keeps the GUID and the function on one version.

use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;

use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::UI::Shell::{
    FOLDERID_ProgramFiles, FOLDERID_System, FOLDERID_Windows, SHGetKnownFolderPath,
};
use windows_sys::core::{GUID, PWSTR};

/// The known folder `id` (no flags, the calling user's token), or `None` when it cannot be
/// resolved.
fn known_folder(id: &GUID) -> Option<PathBuf> {
    let mut path: PWSTR = std::ptr::null_mut();
    // SAFETY: `id` is a valid GUID reference, the token is null (the current user), and `path`
    // is a valid out-pointer. On return the API owns a COM allocation in `path` (even on
    // failure it may be set), which is read only while valid and always freed once.
    unsafe {
        let hr = SHGetKnownFolderPath(id, 0, std::ptr::null_mut(), &mut path);
        let result = if hr == 0 && !path.is_null() {
            let mut len = 0;
            while *path.add(len) != 0 {
                len += 1;
            }
            let wide = std::slice::from_raw_parts(path, len);
            Some(PathBuf::from(OsString::from_wide(wide)))
        } else {
            None
        };
        CoTaskMemFree(path.cast());
        result
    }
}

/// The System32 folder (`FOLDERID_System`).
#[must_use]
pub fn system_dir() -> Option<PathBuf> {
    known_folder(&FOLDERID_System)
}

/// The per-machine Program Files folder (`FOLDERID_ProgramFiles`).
#[must_use]
pub fn program_files_dir() -> Option<PathBuf> {
    known_folder(&FOLDERID_ProgramFiles)
}

/// The Windows folder (`FOLDERID_Windows`).
#[must_use]
pub fn windows_dir() -> Option<PathBuf> {
    known_folder(&FOLDERID_Windows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_folder_is_the_existing_system32_under_systemroot() {
        let system = system_dir().expect("the System folder resolves");
        assert!(system.is_dir(), "{} is not a directory", system.display());
        let root = std::env::var_os("SystemRoot").expect("SystemRoot is set on Windows");
        let expected = PathBuf::from(root).join("System32");
        assert_eq!(
            system.canonicalize().unwrap(),
            expected.canonicalize().unwrap()
        );
    }

    #[test]
    fn windows_and_program_files_folders_exist() {
        assert!(windows_dir().is_some_and(|p| p.is_dir()));
        assert!(program_files_dir().is_some_and(|p| p.is_dir()));
    }
}
