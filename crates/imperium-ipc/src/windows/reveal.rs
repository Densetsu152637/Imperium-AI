//! Showing a file selected in its folder in File Explorer (the parent module allows `unsafe`):
//! `SHOpenFolderAndSelectItems` on an item list made from the path. Nothing is opened or run: the
//! shell shows the folder and selects the item. The desktop app calls it for *Reveal in folder*,
//! after it has checked the path lies inside one of the session's folders.

use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows_sys::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows_sys::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows_sys::Win32::UI::Shell::{ILCreateFromPathW, ILFree, SHOpenFolderAndSelectItems};

/// COM for the calling thread, for as long as the value lives: uninitialised again only when this
/// call initialised it (a thread already in another mode keeps its own).
struct Com {
    initialised: bool,
}

impl Com {
    fn enter() -> io::Result<Self> {
        // SAFETY: the reserved pointer must be null; the flags are valid `COINIT` values.
        let result = unsafe {
            CoInitializeEx(
                std::ptr::null(),
                (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
            )
        };
        if result >= 0 {
            // S_OK or S_FALSE: either way this call holds one reference to release.
            Ok(Self { initialised: true })
        } else if result == RPC_E_CHANGED_MODE {
            // COM is already on for this thread in the multithreaded mode, which the shell call
            // also works in; it is not ours to end.
            Ok(Self { initialised: false })
        } else {
            Err(io::Error::from_raw_os_error(result))
        }
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.initialised {
            // SAFETY: balances the successful `CoInitializeEx` of `enter`. The value is made and
            // dropped inside `reveal`, a synchronous function, so on the same thread.
            unsafe { CoUninitialize() };
        }
    }
}

/// The path as a NUL-terminated UTF-16 string, refusing one with a NUL inside.
fn wide(path: &Path) -> io::Result<Vec<u16>> {
    let text: &OsStr = path.as_os_str();
    let mut units: Vec<u16> = text.encode_wide().collect();
    if units.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the path holds a NUL character",
        ));
    }
    units.push(0);
    Ok(units)
}

/// Shows `file` selected in its folder in File Explorer. `file` must be an absolute path to an
/// existing item; the caller has checked where it is.
///
/// # Errors
///
/// When COM cannot start on this thread, the shell cannot make an item list for the path (it does
/// not exist, or is not a path), or the shell refuses to show it.
pub fn reveal(file: &Path) -> io::Result<()> {
    if !file.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the path is not absolute",
        ));
    }
    let path = wide(file)?;
    let _com = Com::enter()?;
    // SAFETY: `path` is a NUL-terminated UTF-16 string that outlives the call.
    let item = unsafe { ILCreateFromPathW(path.as_ptr()) };
    if item.is_null() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "the shell could not find the item to show",
        ));
    }
    // SAFETY: `item` is the non-null item list made above, alive until `ILFree` below; with no
    // children (`cidl` 0) the shell opens the item's folder and selects the item itself.
    let result = unsafe { SHOpenFolderAndSelectItems(item, 0, std::ptr::null(), 0) };
    // SAFETY: `item` came from `ILCreateFromPathW` and is freed once, after its last use.
    unsafe { ILFree(item) };
    if result < 0 {
        return Err(io::Error::from_raw_os_error(result));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_relative_path_or_one_with_a_nul_is_refused_before_the_shell_is_asked() {
        assert_eq!(
            reveal(Path::new("relative\\file.txt")).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(
            wide(Path::new("C:\\a\u{0}b")).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(wide(Path::new("C:\\a")).unwrap(), [67, 58, 92, 97, 0]);
    }

    #[test]
    fn a_missing_item_is_an_error_and_com_is_left_balanced() {
        let missing = std::env::temp_dir().join("imperium-reveal-missing-7b\\nothing.txt");
        assert!(reveal(&missing).is_err());
        // A second call on the same thread starts COM again: the first one ended it.
        assert!(reveal(&missing).is_err());
    }
}
