//! How many names a file has (its hard links), from its open handle, so a reader that opened a
//! file can refuse one with more than one name without a second lookup by path.

use std::io;
use std::os::windows::io::AsRawHandle;

use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
};

/// The number of hard links of the open `file`.
///
/// # Errors
///
/// When Windows cannot report the file's information.
pub fn link_count(file: &std::fs::File) -> io::Result<u32> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the handle is `file`'s own and stays open for the call (it is borrowed), and
    // `info` is a valid, writable `BY_HANDLE_FILE_INFORMATION` the call fills in.
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info.nNumberOfLinks)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_name_is_counted() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("a.txt");
        std::fs::write(&first, "x").unwrap();
        let file = std::fs::File::open(&first).unwrap();
        assert_eq!(link_count(&file).unwrap(), 1);
        std::fs::hard_link(&first, dir.path().join("b.txt")).unwrap();
        assert_eq!(link_count(&file).unwrap(), 2);
    }
}
