//! The access list and the file flags of a file, copied to another from handle to handle (macOS).
//!
//! `fcopyfile` with `COPYFILE_METADATA` is not used: it copies the time of the last change too,
//! keeps the entries the new file got from its folder instead of those the old one had, and does
//! not report every failure. No crate wraps the calls used here (`acl_get_fd_np` and its
//! relatives, in libSystem), so this module allows `unsafe`; each block says why it is sound.
#![allow(unsafe_code)]

use std::ffi::{CStr, c_char, c_int, c_void};
use std::io;
use std::os::fd::AsRawFd;
use std::os::macos::fs::MetadataExt;
use std::ptr::null_mut;

/// `ACL_TYPE_EXTENDED`, the only kind macOS has.
const ACL_TYPE_EXTENDED: c_int = 0x0000_0100;

unsafe extern "C" {
    // Declared as in <sys/acl.h>; `acl_t` is an opaque pointer.
    fn acl_get_fd_np(fd: c_int, kind: c_int) -> *mut c_void;
    fn acl_set_fd_np(fd: c_int, acl: *mut c_void, kind: c_int) -> c_int;
    fn acl_init(count: c_int) -> *mut c_void;
    fn acl_to_text(acl: *mut c_void, length: *mut libc::ssize_t) -> *mut c_char;
    fn acl_free(object: *mut c_void) -> c_int;
}

/// Memory of the `acl_*` functions (a list or its text), freed on drop. Never null.
struct AclMemory(*mut c_void);

impl Drop for AclMemory {
    fn drop(&mut self) {
        // SAFETY: the pointer came from an `acl_*` call documented to be freed with `acl_free`,
        // and this is its only owner.
        unsafe { acl_free(self.0) };
    }
}

/// The access list of `file`; `None` when it has none.
fn access_list(file: &std::fs::File) -> io::Result<Option<AclMemory>> {
    // SAFETY: the descriptor is `file`'s own and open for the call, which takes nothing else.
    let list = unsafe { acl_get_fd_np(file.as_raw_fd(), ACL_TYPE_EXTENDED) };
    if !list.is_null() {
        return Ok(Some(AclMemory(list)));
    }
    let error = io::Error::last_os_error();
    match error.raw_os_error() {
        // ENOTSUP: a file system without access lists.
        Some(libc::ENOENT | libc::ENOTSUP) => Ok(None),
        _ => Err(error),
    }
}

/// The entries of the access list of `file`, one a line; empty when it has none.
fn entries(file: &std::fs::File) -> io::Result<Vec<String>> {
    let Some(list) = access_list(file)? else {
        return Ok(Vec::new());
    };
    // SAFETY: `list` holds a valid list; the length is optional and null.
    let text = unsafe { acl_to_text(list.0, null_mut()) };
    if text.is_null() {
        return Err(io::Error::last_os_error());
    }
    let text = AclMemory(text.cast());
    // SAFETY: the call above gave a NUL-terminated string, which `text` keeps alive past the copy.
    let shown = unsafe { CStr::from_ptr(text.0.cast()) }.to_string_lossy();
    // The first line is the format's version.
    Ok(shown
        .lines()
        .filter(|line| !line.starts_with("!#acl"))
        .map(str::to_owned)
        .collect())
}

/// Gives `new` exactly the access list of `old`, inherited entries included, or none when it has
/// none, and reads it back.
///
/// # Errors
/// When the list cannot be read or set, or the system kept another one.
pub fn copy_access_list(old: &std::fs::File, new: &std::fs::File) -> io::Result<()> {
    let wanted = entries(old)?;
    if entries(new)? == wanted {
        return Ok(());
    }
    let list = match access_list(old)? {
        Some(list) => list,
        None => {
            // SAFETY: the call takes a count and gives an empty list, or null.
            let empty = unsafe { acl_init(0) };
            if empty.is_null() {
                return Err(io::Error::last_os_error());
            }
            AclMemory(empty)
        }
    };
    // SAFETY: the descriptor is `new`'s own and open for the call; `list` holds a valid list,
    // which the call only reads.
    if unsafe { acl_set_fd_np(new.as_raw_fd(), list.0, ACL_TYPE_EXTENDED) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if entries(new)? != wanted {
        return Err(io::Error::other("the system changed it"));
    }
    Ok(())
}

/// Gives `new` the file flags of `old` (hidden, and the rest `chflags` lists), and reads them
/// back.
///
/// # Errors
/// When they cannot be set, or `old` is compressed, which a new file is not.
pub fn copy_flags(old: &std::fs::File, new: &std::fs::File) -> io::Result<()> {
    let wanted = old.metadata()?.st_flags();
    if wanted & libc::UF_COMPRESSED != 0 {
        return Err(io::Error::other("it is compressed by the file system"));
    }
    if new.metadata()?.st_flags() == wanted {
        return Ok(());
    }
    // SAFETY: the descriptor is `new`'s own and open for the call; the flags are a plain value.
    if unsafe { libc::fchflags(new.as_raw_fd(), wanted) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if new.metadata()?.st_flags() != wanted {
        return Err(io::Error::other("the system changed them"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::path::Path;
    use std::process::Command;

    fn run(program: &str, args: &[&str], path: &Path) {
        let status = Command::new(program).args(args).arg(path).status().unwrap();
        assert!(status.success(), "{program} {args:?}");
    }

    #[test]
    fn an_access_list_is_copied_exactly_and_an_inherited_one_is_taken_away() {
        let dir = tempfile::tempdir().unwrap();
        let (old, plain) = (dir.path().join("old"), dir.path().join("plain"));
        std::fs::write(&old, "x").unwrap();
        std::fs::write(&plain, "x").unwrap();
        run("chmod", &["+a", "everyone allow read"], &old);
        // Files made in the folder from now on get an entry of their own.
        run(
            "chmod",
            &["+a", "everyone allow readattr,file_inherit"],
            dir.path(),
        );
        let new = File::create(dir.path().join("new")).unwrap();
        let (old, plain) = (File::open(old).unwrap(), File::open(plain).unwrap());
        assert_eq!(entries(&new).unwrap().len(), 1);
        assert_ne!(entries(&new).unwrap(), entries(&old).unwrap());

        copy_access_list(&old, &new).unwrap();
        assert_eq!(entries(&new).unwrap(), entries(&old).unwrap());
        assert_eq!(entries(&new).unwrap().len(), 1);
        copy_access_list(&plain, &new).unwrap();
        assert!(entries(&new).unwrap().is_empty());
        run("chmod", &["-N"], dir.path());
    }

    #[test]
    fn the_hidden_flag_is_copied() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("old");
        std::fs::write(&old, "x").unwrap();
        run("chflags", &["hidden"], &old);
        let new = File::create(dir.path().join("new")).unwrap();
        copy_flags(&File::open(&old).unwrap(), &new).unwrap();
        assert_eq!(
            new.metadata().unwrap().st_flags() & libc::UF_HIDDEN,
            libc::UF_HIDDEN
        );
    }
}
