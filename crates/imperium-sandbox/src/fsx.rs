//! Link-safe file-system access. A [`Dir`] is a handle to a folder; every entry under it is
//! opened without following a link, and checked on the open handle, never by name.
//!
//! On Unix a [`Dir`] holds a directory descriptor and each call is relative to it (`openat` with
//! `O_NOFOLLOW`), so a folder swapped for a link after it was opened changes nothing. On Windows
//! std opens by path with `FILE_FLAG_OPEN_REPARSE_POINT` and the handle's attributes say whether
//! the entry is a reparse point; the path of each folder was itself opened that way, one
//! component at a time.

use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io,
    path::{Path, PathBuf},
};

/// What an entry is, looked at without following it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    File,
    Dir,
    /// A symbolic link, or on Windows any reparse point.
    Link,
    /// A FIFO, socket or device (or anything else that is not a file, folder or link).
    Special(&'static str),
}

/// What the open handle of a regular file says.
#[derive(Clone, Copy, Debug)]
pub(crate) struct FileInfo {
    /// The permission bits (`0o644` where the OS has none).
    pub(crate) mode: u32,
    /// The hard link count (1 where the OS does not say).
    pub(crate) nlink: u64,
}

pub(crate) use imp::Dir;

#[cfg(unix)]
mod imp {
    use std::os::{
        fd::OwnedFd,
        unix::ffi::{OsStrExt, OsStringExt},
    };

    use rustix::fs::{AtFlags, FileType, Mode, OFlags};

    use super::*;

    pub(crate) struct Dir {
        fd: OwnedFd,
    }

    fn name_err(name: &OsStr) -> io::Error {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is not a plain name", name.to_string_lossy()),
        )
    }

    fn plain(name: &OsStr) -> io::Result<&OsStr> {
        let bytes = name.as_bytes();
        if bytes.is_empty()
            || bytes.contains(&b'/')
            || bytes.contains(&0)
            || name == "."
            || name == ".."
        {
            return Err(name_err(name));
        }
        Ok(name)
    }

    impl Dir {
        pub(crate) fn open_root(path: &Path) -> io::Result<Self> {
            let fd = rustix::fs::openat(
                rustix::fs::CWD,
                path,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )?;
            Ok(Self { fd })
        }

        pub(crate) fn list(&self) -> io::Result<Vec<OsString>> {
            let mut names = Vec::new();
            for entry in rustix::fs::Dir::read_from(&self.fd)? {
                let entry = entry?;
                let name = entry.file_name().to_bytes();
                if name != b"." && name != b".." {
                    names.push(OsString::from_vec(name.to_vec()));
                }
            }
            names.sort();
            Ok(names)
        }

        /// The device this folder is on.
        #[allow(clippy::unnecessary_cast)]
        pub(crate) fn device(&self) -> Option<u64> {
            rustix::fs::fstat(&self.fd)
                .ok()
                .map(|stat| stat.st_dev as u64)
        }

        #[allow(clippy::unnecessary_cast)]
        pub(crate) fn kind(&self, name: &OsStr) -> io::Result<(Kind, u64, Option<u64>)> {
            let stat = rustix::fs::statat(&self.fd, plain(name)?, AtFlags::SYMLINK_NOFOLLOW)?;
            let size = u64::try_from(stat.st_size).unwrap_or(0);
            let kind = match FileType::from_raw_mode(stat.st_mode) {
                FileType::RegularFile => Kind::File,
                FileType::Directory => Kind::Dir,
                FileType::Symlink => Kind::Link,
                FileType::Fifo => Kind::Special("fifo"),
                FileType::Socket => Kind::Special("socket"),
                FileType::CharacterDevice | FileType::BlockDevice => Kind::Special("device"),
                _ => Kind::Special("special"),
            };
            Ok((kind, size, Some(stat.st_dev as u64)))
        }

        pub(crate) fn open_dir(&self, name: &OsStr) -> io::Result<Self> {
            let fd = rustix::fs::openat(
                &self.fd,
                plain(name)?,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )?;
            Ok(Self { fd })
        }

        #[allow(clippy::unnecessary_cast)]
        pub(crate) fn open_file(&self, name: &OsStr) -> io::Result<(File, FileInfo)> {
            // `O_NONBLOCK` so a FIFO swapped in after the walk cannot block the open; the
            // handle is then checked, and anything but a regular file is refused.
            let fd = rustix::fs::openat(
                &self.fd,
                plain(name)?,
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
                Mode::empty(),
            )?;
            let stat = rustix::fs::fstat(&fd)?;
            if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
                return Err(io::Error::other("not a regular file"));
            }
            let info = FileInfo {
                mode: (stat.st_mode as u32) & 0o7777,
                nlink: stat.st_nlink as u64,
            };
            Ok((File::from(fd), info))
        }

        pub(crate) fn read_link(&self, name: &OsStr) -> io::Result<PathBuf> {
            let target = rustix::fs::readlinkat(&self.fd, plain(name)?, Vec::new())?;
            Ok(PathBuf::from(OsString::from_vec(target.into_bytes())))
        }

        pub(crate) fn create_dir(&self, name: &OsStr) -> io::Result<()> {
            rustix::fs::mkdirat(&self.fd, plain(name)?, Mode::from_raw_mode(0o755))?;
            Ok(())
        }

        /// A new file in this folder, never an existing one and never through a link.
        #[allow(clippy::unnecessary_cast)]
        pub(crate) fn create_new(&self, name: &OsStr, mode: u32) -> io::Result<File> {
            let fd = rustix::fs::openat(
                &self.fd,
                plain(name)?,
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::from_bits_truncate((mode & 0o777) as rustix::fs::RawMode),
            )?;
            Ok(File::from(fd))
        }

        pub(crate) fn rename(&self, from: &OsStr, to: &OsStr) -> io::Result<()> {
            rustix::fs::renameat(&self.fd, plain(from)?, &self.fd, plain(to)?)?;
            Ok(())
        }

        pub(crate) fn remove_file(&self, name: &OsStr) -> io::Result<()> {
            rustix::fs::unlinkat(&self.fd, plain(name)?, AtFlags::empty())?;
            Ok(())
        }
    }
}

#[cfg(windows)]
mod imp {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};

    use super::*;

    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

    /// A folder, held open for as long as the `Dir` lives: with every ancestor's handle too, and
    /// none of them shared for delete, so no folder on the way down can be renamed or swapped
    /// for a link while the walk is below it.
    pub(crate) struct Dir {
        path: PathBuf,
        held: Vec<File>,
    }

    const FILE_SHARE_READ: u32 = 0x1;
    const FILE_SHARE_WRITE: u32 = 0x2;

    /// Opens a folder as itself, not shared for delete, and checks the handle.
    fn open_held(path: &Path) -> io::Result<File> {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)?;
        let meta = file.metadata()?;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::other("a reparse point"));
        }
        if !meta.is_dir() {
            return Err(io::Error::other("not a folder"));
        }
        Ok(file)
    }

    fn plain(name: &OsStr) -> io::Result<&OsStr> {
        let text = name.to_string_lossy();
        if text.is_empty() || text.contains(['/', '\\', '\0']) || text == "." || text == ".." {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{text} is not a plain name"),
            ));
        }
        Ok(name)
    }

    /// Opens `path` as itself (a reparse point is not followed) and checks the handle.
    fn open_plain(path: &Path, directory: bool) -> io::Result<File> {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)?;
        let meta = file.metadata()?;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::other("a reparse point"));
        }
        if meta.is_dir() != directory {
            return Err(io::Error::other(if directory {
                "not a folder"
            } else {
                "not a regular file"
            }));
        }
        Ok(file)
    }

    impl Dir {
        pub(crate) fn open_root(path: &Path) -> io::Result<Self> {
            Ok(Self {
                path: path.to_path_buf(),
                held: vec![open_held(path)?],
            })
        }

        pub(crate) fn device(&self) -> Option<u64> {
            None
        }

        pub(crate) fn list(&self) -> io::Result<Vec<OsString>> {
            let mut names = Vec::new();
            for entry in std::fs::read_dir(&self.path)? {
                names.push(entry?.file_name());
            }
            names.sort();
            Ok(names)
        }

        pub(crate) fn kind(&self, name: &OsStr) -> io::Result<(Kind, u64, Option<u64>)> {
            let meta = std::fs::symlink_metadata(self.path.join(plain(name)?))?;
            let kind = if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                Kind::Link
            } else if meta.is_dir() {
                Kind::Dir
            } else if meta.is_file() {
                Kind::File
            } else {
                Kind::Special("special")
            };
            Ok((kind, meta.len(), None))
        }

        pub(crate) fn open_dir(&self, name: &OsStr) -> io::Result<Self> {
            let path = self.path.join(plain(name)?);
            let handle = open_held(&path)?;
            let mut held = self
                .held
                .iter()
                .map(File::try_clone)
                .collect::<io::Result<Vec<_>>>()?;
            held.push(handle);
            Ok(Self { path, held })
        }

        pub(crate) fn open_file(&self, name: &OsStr) -> io::Result<(File, FileInfo)> {
            let file = open_plain(&self.path.join(plain(name)?), false)?;
            Ok((
                file,
                FileInfo {
                    mode: 0o644,
                    nlink: 1,
                },
            ))
        }

        pub(crate) fn read_link(&self, name: &OsStr) -> io::Result<PathBuf> {
            std::fs::read_link(self.path.join(plain(name)?))
        }

        pub(crate) fn create_dir(&self, name: &OsStr) -> io::Result<()> {
            std::fs::create_dir(self.path.join(plain(name)?))
        }

        pub(crate) fn create_new(&self, name: &OsStr, _mode: u32) -> io::Result<File> {
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(self.path.join(plain(name)?))
        }

        pub(crate) fn rename(&self, from: &OsStr, to: &OsStr) -> io::Result<()> {
            std::fs::rename(self.path.join(plain(from)?), self.path.join(plain(to)?))
        }

        #[allow(clippy::permissions_set_readonly_false)]
        pub(crate) fn remove_file(&self, name: &OsStr) -> io::Result<()> {
            let path = self.path.join(plain(name)?);
            match std::fs::remove_file(&path) {
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                    // A read-only file: clear the flag on the file itself, then delete it.
                    let mut permissions = std::fs::symlink_metadata(&path)?.permissions();
                    permissions.set_readonly(false);
                    std::fs::set_permissions(&path, permissions)?;
                    std::fs::remove_file(&path)
                }
                other => other,
            }
        }
    }
}
