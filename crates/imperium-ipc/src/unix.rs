//! The Unix domain socket transport.

use std::io;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use tokio::net::{UnixListener, UnixStream};

/// One accepted or connected socket.
pub type Stream = UnixStream;

/// Folder inside the data directory that holds the socket. Created 0700, so no other user can
/// reach the socket even for the instant between `bind` and the `chmod`.
const DIRECTORY: &str = "ipc";
const SOCKET: &str = "daemon.sock";

/// The process id of the other end of an accepted connection, as the operating system reports
/// it (`SO_PEERCRED`); `None` when it cannot say.
pub fn peer_pid(stream: &Stream) -> Option<u32> {
    stream
        .peer_cred()
        .ok()
        .and_then(|credentials| credentials.pid())
        .and_then(|pid| u32::try_from(pid).ok())
}

/// A chosen socket folder, held open so what was checked is what is used: the descriptor keeps
/// the folder's inode from being reused, and `(dev, ino)` is compared with what the path names
/// now ([`Listener::verify_folder`]).
#[derive(Debug)]
struct Pinned {
    folder: PathBuf,
    dev: u64,
    ino: u64,
    _handle: std::fs::File,
}

/// A listening socket at `<data>/ipc/daemon.sock`. The file is removed when this is dropped.
#[derive(Debug)]
pub struct Listener {
    inner: UnixListener,
    path: PathBuf,
    pinned: Option<Pinned>,
}

impl Listener {
    /// Binds the socket under `data_dir`. A leftover file from a daemon that died is removed;
    /// a socket another process still answers on, or any file that is not a socket, is an error.
    pub fn bind(data_dir: &Path) -> io::Result<Self> {
        let directory = data_dir.join(DIRECTORY);
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&directory)?;
        // An existing folder keeps its mode through `create`; make it private regardless.
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700))?;
        Self::bind_socket(&directory, None)
    }

    /// Binds the socket in `folder` itself, a folder the operator chose (`daemon.socket_dir`,
    /// bind-mounted from the host in the server image). Nothing is repaired: an existing folder
    /// must be a real folder (not a link), owned by this process's user, mode 0700 (no group or
    /// other bits, the owner able to use it), or it is refused with a message naming what to
    /// fix. A missing folder is created (mode 0700). Then as [`Listener::bind`].
    ///
    /// The folder is opened once without following a link and checked through that descriptor
    /// (`fstat`), not by its path, which another process could swap between a check and the use.
    /// After the bind the path is compared with the descriptor again; callers repeat that with
    /// [`Listener::verify_folder`] after writing files beside the socket.
    pub fn bind_in(folder: &Path) -> io::Result<Self> {
        Self::bind_in_after(folder, &|| {})
    }

    /// [`Listener::bind_in`] with a hook that runs between the check and the bind (the window a
    /// swap of the folder would use), for the tests.
    fn bind_in_after(folder: &Path, between: &dyn Fn()) -> io::Result<Self> {
        let handle = match open_folder(folder) {
            Ok(handle) => handle,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                std::fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(folder)?;
                let handle = open_folder(folder)?;
                // Private whatever the umask said, through the descriptor (`fchmod`).
                handle.set_permissions(std::fs::Permissions::from_mode(0o700))?;
                handle
            }
            Err(error) => return Err(error),
        };
        let metadata = handle.metadata()?;
        check_folder(folder, &metadata, effective_uid())?;
        let pinned = Pinned {
            folder: folder.to_path_buf(),
            dev: metadata.dev(),
            ino: metadata.ino(),
            _handle: handle,
        };
        between();
        pinned.verify()?;
        Self::bind_socket(folder, Some(pinned))
    }

    fn bind_socket(directory: &Path, pinned: Option<Pinned>) -> io::Result<Self> {
        let path = directory.join(SOCKET);
        remove_stale(&path)?;
        let inner = UnixListener::bind(&path)?;
        // From here the socket file is this listener's: a refusal below drops it, which removes
        // the file again.
        let listener = Listener {
            inner,
            path,
            pinned,
        };
        listener.verify_folder()?;
        std::fs::set_permissions(&listener.path, std::fs::Permissions::from_mode(0o600))?;
        Ok(listener)
    }

    /// For a folder chosen with [`Listener::bind_in`]: fails if the path no longer names the
    /// folder that was checked (it was swapped or replaced by a link). Always fine otherwise.
    pub fn verify_folder(&self) -> io::Result<()> {
        self.pinned.as_ref().map_or(Ok(()), Pinned::verify)
    }

    /// Where clients connect (a file path), for the endpoint file.
    pub fn address(&self) -> String {
        self.path.display().to_string()
    }

    pub async fn accept(&mut self) -> io::Result<Stream> {
        self.inner.accept().await.map(|(stream, _)| stream)
    }
}

impl Pinned {
    fn verify(&self) -> io::Result<()> {
        let now = std::fs::symlink_metadata(&self.folder)?;
        if now.file_type().is_symlink() || now.dev() != self.dev || now.ino() != self.ino {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "the socket folder {} was replaced while the daemon was starting; \
                     nothing else may change it",
                    self.folder.display()
                ),
            ));
        }
        Ok(())
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        // Best effort: the next start also clears a leftover.
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Opens `folder` read-only as a folder without following a link, so the checks that follow
/// are on the folder opened, whatever the path names afterwards.
fn open_folder(folder: &Path) -> io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(folder)
        .map_err(|error| {
            // Opening a link with `O_NOFOLLOW|O_DIRECTORY` fails with ENOTDIR on Linux and ELOOP
            // elsewhere, so what the path is decides the message, not the code.
            let is_link = std::fs::symlink_metadata(folder)
                .is_ok_and(|metadata| metadata.file_type().is_symlink());
            if is_link {
                return io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!(
                        "the socket folder {} is a symbolic link; use the real folder",
                        folder.display()
                    ),
                );
            }
            match error.raw_os_error() {
                Some(code) if code == libc::ENOTDIR => io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("the socket folder {} is not a folder", folder.display()),
                ),
                _ => error,
            }
        })
}

/// The user this process runs as.
#[allow(unsafe_code)]
fn effective_uid() -> u32 {
    // SAFETY: `geteuid` takes no arguments, touches no memory and cannot fail.
    unsafe { libc::geteuid() }
}

/// Refuses a socket folder another user could use: a link (it could point anywhere), anything
/// that is not a folder, a folder owned by another user, or one with group or other bits.
fn check_folder(folder: &Path, metadata: &std::fs::Metadata, uid: u32) -> io::Result<()> {
    let refuse = |why: String| Err(io::Error::new(io::ErrorKind::PermissionDenied, why));
    if metadata.file_type().is_symlink() {
        return refuse(format!(
            "the socket folder {} is a symbolic link; use the real folder",
            folder.display()
        ));
    }
    if !metadata.is_dir() {
        return refuse(format!(
            "the socket folder {} is not a folder",
            folder.display()
        ));
    }
    if metadata.uid() != uid {
        return refuse(format!(
            "the socket folder {} is owned by user {}, not by the daemon's user {uid}; chown it",
            folder.display(),
            metadata.uid()
        ));
    }
    let mode = metadata.mode() & 0o777;
    if mode & 0o077 != 0 || mode & 0o700 != 0o700 {
        return refuse(format!(
            "the socket folder {} has mode {mode:03o}; it must be 700 (chmod 700)",
            folder.display()
        ));
    }
    Ok(())
}

/// Removes `path` when it is a socket nobody listens on.
fn remove_stale(path: &Path) -> io::Result<()> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if !metadata.file_type().is_socket() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} exists and is not a socket", path.display()),
        ));
    }
    // A synchronous probe: a refused connection means the owner is gone.
    match std::os::unix::net::UnixStream::connect(path) {
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::AddrInUse,
            format!("another process is listening on {}", path.display()),
        )),
        Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
            std::fs::remove_file(path)
        }
        Err(error) => Err(error),
    }
}

/// Whether `error` from [`connect`] means the socket was busy: never on Unix, where a socket's
/// backlog queues each client instead (kept so callers need no platform branch).
pub fn is_busy(_error: &io::Error) -> bool {
    false
}

/// Connects to a daemon's socket. `_expected_pid` is only used on Windows, where a named pipe
/// could be created by another user; a Unix socket sits in a folder only this user can enter.
pub async fn connect(address: &str, _expected_pid: Option<u32>) -> io::Result<Stream> {
    UnixStream::connect(address).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn the_socket_is_private_carries_bytes_and_is_removed_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let mut listener = Listener::bind(dir.path()).unwrap();
        let address = listener.address();
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(Path::new(&address)), 0o600);
        assert_eq!(mode(&dir.path().join(DIRECTORY)), 0o700);

        let server = tokio::spawn(async move {
            let mut stream = listener.accept().await.unwrap();
            let mut byte = [0u8; 1];
            stream.read_exact(&mut byte).await.unwrap();
            stream.write_all(&[byte[0] + 1]).await.unwrap();
            listener
        });
        let mut client = connect(&address, None).await.unwrap();
        client.write_all(&[41]).await.unwrap();
        let mut reply = [0u8; 1];
        client.read_exact(&mut reply).await.unwrap();
        assert_eq!(reply, [42]);

        drop(server.await.unwrap());
        assert!(!Path::new(&address).exists());
    }

    #[test]
    fn a_plain_file_where_the_folder_belongs_is_an_error_not_a_panic() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(DIRECTORY), b"not a folder").unwrap();
        assert!(Listener::bind(dir.path()).is_err());
    }

    #[tokio::test]
    async fn a_stale_socket_is_replaced_but_a_live_one_or_a_plain_file_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let live = Listener::bind(dir.path()).unwrap();
        let path = PathBuf::from(live.address());

        // A live listener is never taken over.
        let error = Listener::bind(dir.path()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AddrInUse);
        drop(live);

        // A crash leaves the file with nobody listening: bind a socket and drop it unlinked.
        drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
        assert!(path.exists());
        let replacement = Listener::bind(dir.path()).unwrap();
        assert_eq!(replacement.address(), path.display().to_string());
        drop(replacement);

        // Something that is not a socket is left alone.
        std::fs::write(&path, b"mine").unwrap();
        let error = Listener::bind(dir.path()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&path).unwrap(), b"mine");
    }

    fn mode_of(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[tokio::test]
    async fn a_chosen_folder_is_created_private_and_used_again_when_it_exists() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("run");

        let listener = Listener::bind_in(&folder).unwrap();
        assert_eq!(PathBuf::from(listener.address()), folder.join(SOCKET));
        assert_eq!(mode_of(&folder), 0o700);
        assert_eq!(mode_of(&folder.join(SOCKET)), 0o600);
        drop(listener);
        assert!(!folder.join(SOCKET).exists());
        // The folder stays, and a restart binds in it again.
        drop(Listener::bind_in(&folder).unwrap());
    }

    #[test]
    fn a_chosen_folder_with_group_or_other_bits_is_refused_and_left_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        for bits in [0o750, 0o705, 0o770, 0o777] {
            let folder = dir.path().join(format!("open-{bits:o}"));
            std::fs::create_dir(&folder).unwrap();
            std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(bits)).unwrap();
            let error = Listener::bind_in(&folder).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
            assert!(error.to_string().contains("chmod 700"), "{error}");
            // Refused means untouched: nothing was repaired and no socket was made.
            assert_eq!(mode_of(&folder), bits);
            assert!(!folder.join(SOCKET).exists());
        }
    }

    #[test]
    fn a_chosen_folder_that_is_a_link_or_a_file_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir(&real).unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o700)).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let error = Listener::bind_in(&link).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(error.to_string().contains("symbolic link"), "{error}");
        assert!(!real.join(SOCKET).exists());

        let file = dir.path().join("file");
        std::fs::write(&file, b"x").unwrap();
        let error = Listener::bind_in(&file).unwrap_err();
        assert!(error.to_string().contains("not a folder"), "{error}");
    }

    #[test]
    fn a_chosen_folder_owned_by_another_user_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("run");
        std::fs::create_dir(&folder).unwrap();
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
        let metadata = std::fs::symlink_metadata(&folder).unwrap();
        // The check compares against the daemon's uid, so a different one stands for the
        // folder belonging to someone else.
        check_folder(&folder, &metadata, effective_uid()).unwrap();
        let error = check_folder(&folder, &metadata, effective_uid() + 1).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(error.to_string().contains("owned by user"), "{error}");
    }

    #[test]
    fn a_folder_swapped_for_a_link_after_the_check_is_caught_and_leaves_no_socket() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("run");
        std::fs::create_dir(&folder).unwrap();
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
        let elsewhere = dir.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        let (moved, target) = (dir.path().join("moved"), elsewhere.clone());
        let swap = {
            let folder = folder.clone();
            move || {
                std::fs::rename(&folder, &moved).unwrap();
                std::os::unix::fs::symlink(&target, &folder).unwrap();
            }
        };
        let error = Listener::bind_in_after(&folder, &swap).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(error.to_string().contains("replaced"), "{error}");
        assert!(!elsewhere.join(SOCKET).exists());
    }

    #[tokio::test]
    async fn a_folder_swapped_after_the_bind_is_caught_by_verify_folder() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("run");
        let listener = Listener::bind_in(&folder).unwrap();
        listener.verify_folder().unwrap();
        std::fs::rename(&folder, dir.path().join("moved")).unwrap();
        std::fs::create_dir(&folder).unwrap();
        assert!(listener.verify_folder().is_err());
        // Nothing to compare for the default folder.
        let default = Listener::bind(dir.path()).unwrap();
        default.verify_folder().unwrap();
    }

    #[test]
    fn a_chosen_folder_the_owner_cannot_use_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("run");
        std::fs::create_dir(&folder).unwrap();
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o500)).unwrap();
        let error = Listener::bind_in(&folder).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(error.to_string().contains("chmod 700"), "{error}");
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
}
