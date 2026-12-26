//! A read-only Windows loader lookup. The file is mapped for resources, so its code cannot run.

use std::ffi::c_void;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::ptr;

use super::contract::SENTINEL_DLL;

const LOAD_LIBRARY_AS_DATAFILE: u32 = 0x0000_0002;
const ERROR_MOD_NOT_FOUND: i32 = 126;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
    fn FreeLibrary(module: *mut c_void) -> i32;
}

pub(super) fn detected_library() -> io::Result<String> {
    let name: Vec<_> = std::ffi::OsStr::new(SENTINEL_DLL)
        .encode_wide()
        .chain([0])
        .collect();
    // The name is NUL-terminated, the reserved handle is null and this maps only file data.
    let module = unsafe { LoadLibraryExW(name.as_ptr(), ptr::null_mut(), LOAD_LIBRARY_AS_DATAFILE) };
    if module.is_null() {
        let error = io::Error::last_os_error();
        return if error.raw_os_error() == Some(ERROR_MOD_NOT_FOUND) {
            Ok("none".into())
        } else {
            Err(error)
        };
    }
    // This releases the non-null handle from LoadLibraryExW above.
    if unsafe { FreeLibrary(module) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(SENTINEL_DLL.into())
}
