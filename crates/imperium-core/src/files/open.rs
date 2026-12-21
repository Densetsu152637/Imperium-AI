//! Opening a root directory without following a link at any component, and telling it apart
//! from another folder.
//!
//! The open and the check that no link is in the path are one step: on Linux `openat2` with
//! `RESOLVE_NO_SYMLINKS` on the canonical path, elsewhere a walk from the file system's root, one
//! component at a time, each opened without following (a component that is a reparse point on
//! Windows, a junction included, is refused). There is never a check followed by an open.

use std::io;
use std::path::Path;

use cap_std::fs::Dir;

/// Why a root could not be opened.
#[derive(Debug)]
pub(super) enum OpenError {
    /// A component of the path is a link (or on Windows a reparse point).
    Link,
    /// The host cannot open a directory without following links, so none is opened.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    Unavailable(String),
    Io(io::Error),
}

/// What a root's directory is, in one string that can be written to the session record and
/// compared later: the device and inode, or the volume serial number and file index.
pub(super) fn identity(dir: &Dir) -> io::Result<String> {
    identity_of(&dir.dir_metadata()?)
}

/// The same string for any file's metadata (a file is told apart from another, or from itself
/// after a replace, by it).
pub(super) fn identity_of(metadata: &cap_std::fs::Metadata) -> io::Result<String> {
    #[cfg(unix)]
    {
        use cap_std::fs::MetadataExt;
        Ok(format!("u:{:x}:{:x}", metadata.dev(), metadata.ino()))
    }
    #[cfg(windows)]
    {
        use cap_primitives::fs::_WindowsByHandle;
        match (metadata.volume_serial_number(), metadata.file_index()) {
            (Some(volume), Some(index)) => Ok(format!("w:{volume:x}:{index:x}")),
            _ => Err(io::Error::other("the file system gives no file identity")),
        }
    }
}

/// Opens the directory at `canonical` (an absolute path with no link in it) without following a
/// link at any component.
pub(super) fn open_no_follow(canonical: &Path) -> Result<Dir, OpenError> {
    imp::open_no_follow(canonical)
}

#[cfg(target_os = "linux")]
mod imp {
    use super::{Dir, OpenError, Path};
    use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
    use rustix::io::Errno;

    pub(super) fn open_no_follow(canonical: &Path) -> Result<Dir, OpenError> {
        #[cfg(feature = "testing")]
        if super::testing::openat2_refused() {
            return Err(OpenError::Unavailable(unavailable("forced by a test")));
        }
        match openat2(
            CWD,
            canonical,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
        ) {
            Ok(fd) => Ok(Dir::from_std_file(std::fs::File::from(fd))),
            // A symbolic link in the path, or a magic link such as /proc/self/root.
            Err(Errno::LOOP) => Err(OpenError::Link),
            // An old kernel, or a container's seccomp filter that does not know the call: fail
            // closed, never fall back to an open that follows links.
            Err(error @ (Errno::NOSYS | Errno::PERM)) => {
                Err(OpenError::Unavailable(unavailable(&error.to_string())))
            }
            Err(error) => Err(OpenError::Io(error.into())),
        }
    }

    fn unavailable(why: &str) -> String {
        format!(
            "the file pane needs openat2 (Linux 5.6 or later), which this host does not allow \
             ({why}); files are not shown here"
        )
    }
}

#[cfg(not(target_os = "linux"))]
mod imp {
    use super::{Dir, OpenError, Path};
    use std::path::{Component, PathBuf};

    pub(super) fn open_no_follow(canonical: &Path) -> Result<Dir, OpenError> {
        let mut start = PathBuf::new();
        let mut names = Vec::new();
        for component in canonical.components() {
            match component {
                Component::Prefix(_) | Component::RootDir if names.is_empty() => {
                    start.push(component.as_os_str());
                }
                Component::Normal(name) => names.push(name),
                other => {
                    return Err(OpenError::Io(std::io::Error::other(format!(
                        "{} is not a canonical path (at {other:?})",
                        canonical.display()
                    ))));
                }
            }
        }
        if !start.has_root() {
            return Err(OpenError::Io(std::io::Error::other(format!(
                "{} is not an absolute path",
                canonical.display()
            ))));
        }
        let mut current = Dir::open_ambient_dir(&start, cap_std::ambient_authority())
            .map_err(OpenError::Io)?
            .into_std_file();
        for name in names {
            current = open_child(&current, Path::new(name))?;
        }
        Ok(Dir::from_std_file(current))
    }

    /// One component, opened without following it.
    fn open_child(parent: &std::fs::File, name: &Path) -> Result<std::fs::File, OpenError> {
        let child = cap_primitives::fs::open_dir_nofollow(parent, name).map_err(|error| {
            if is_link_error(&error) || is_link_reported_as_not_a_folder(&error, parent, name) {
                OpenError::Link
            } else {
                OpenError::Io(error)
            }
        })?;
        // Windows: a symbolic link or a junction (the reparse tags that stand for another
        // name: std's `is_symlink`, the same classification as `IsReparseTagNameSurrogate`) is
        // not a plain folder. Other reparse points, such as a cloud-files placeholder, are. A
        // reparse point whose tag cannot be read fails closed: std's `metadata` reports the
        // failed query as an error, which is refused here (never read as "not a link").
        #[cfg(windows)]
        if child
            .metadata()
            .map_err(OpenError::Io)?
            .file_type()
            .is_symlink()
        {
            return Err(OpenError::Link);
        }
        Ok(child)
    }

    /// macOS answers `O_NOFOLLOW | O_DIRECTORY` on a symbolic link with ENOTDIR instead of
    /// ELOOP; a component that is a link there is still a link.
    #[cfg(unix)]
    fn is_link_reported_as_not_a_folder(
        error: &std::io::Error,
        parent: &std::fs::File,
        name: &Path,
    ) -> bool {
        use rustix::fs::{AtFlags, FileType, statat};
        use rustix::io::Errno;
        error.raw_os_error() == Some(Errno::NOTDIR.raw_os_error())
            && statat(parent, name, AtFlags::SYMLINK_NOFOLLOW)
                .is_ok_and(|stat| FileType::from_raw_mode(stat.st_mode) == FileType::Symlink)
    }

    #[cfg(windows)]
    fn is_link_reported_as_not_a_folder(
        _error: &std::io::Error,
        _parent: &std::fs::File,
        _name: &Path,
    ) -> bool {
        false
    }

    fn is_link_error(error: &std::io::Error) -> bool {
        // cap-primitives reports a symbolic link it was told not to follow as ELOOP (EMLINK on
        // FreeBSD) on Unix and ERROR_STOPPED_ON_SYMLINK on Windows.
        #[cfg(unix)]
        {
            use rustix::io::Errno;
            matches!(error.raw_os_error(), Some(code) if code == Errno::LOOP.raw_os_error()
                || code == Errno::MLINK.raw_os_error())
        }
        #[cfg(windows)]
        {
            const ERROR_STOPPED_ON_SYMLINK: i32 = 681;
            error.raw_os_error() == Some(ERROR_STOPPED_ON_SYMLINK)
        }
    }
}

#[cfg(all(test, any(unix, windows)))]
mod tests {
    use super::*;

    /// Makes `link` lead to `target`: a symbolic link, or on Windows a junction (which needs no
    /// privilege). False when neither could be made.
    fn link(target: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
        #[cfg(windows)]
        {
            std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .output()
                .is_ok_and(|output| output.status.success())
        }
    }

    /// A plain folder opens, and a link or a junction at any component is refused: the
    /// classification of what counts as a link (name-surrogate reparse points only on Windows).
    #[test]
    fn a_plain_folder_opens_and_a_link_at_any_component_is_refused() {
        let base = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(base.path()).unwrap();
        std::fs::create_dir_all(base.join("real/inner")).unwrap();
        assert!(open_no_follow(&base.join("real/inner")).is_ok());
        if !link(&base.join("real"), &base.join("alias")) {
            eprintln!("skipped the link cases: none could be made here");
            return;
        }
        assert!(matches!(
            open_no_follow(&base.join("alias")),
            Err(OpenError::Link)
        ));
        assert!(matches!(
            open_no_follow(&base.join("alias/inner")),
            Err(OpenError::Link)
        ));
    }
}

/// The test hook that makes a Linux root open answer as a host without `openat2` would.
#[cfg(feature = "testing")]
pub(super) mod testing {
    use std::cell::Cell;

    // Per thread, so a test that sets it does not change what other tests running in the same
    // process see. A synchronous test sets it, opens on its own thread, and clears it.
    thread_local! {
        static REFUSED: Cell<bool> = const { Cell::new(false) };
    }

    pub(in crate::files) fn set(refused: bool) {
        REFUSED.with(|flag| flag.set(refused));
    }

    #[cfg(target_os = "linux")]
    pub(in crate::files) fn openat2_refused() -> bool {
        REFUSED.with(Cell::get)
    }
}
