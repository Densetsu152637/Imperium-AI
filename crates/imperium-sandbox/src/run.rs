//! A run's private folder, its lock, and the sweep of folders a crash left behind.
//!
//! ```text
//! <run root>/<run id>/
//!   workspace/   a copy of the caller's workspace
//!   home/        empty
//!   tmp/         empty
//!   manifest     the copy's starting manifest, written here and never mounted
//!   lock         held (an exclusive file lock) while the run is alive
//! <run root>/<run id>.keep
//!                the run was kept for debugging; beside the folder, since on Windows a command
//!                may write in the run folder itself
//! <run root>/<run id>.profile
//!                (Windows) the run has an AppContainer profile of its own
//! ```

use std::{
    collections::hash_map::RandomState,
    fs::{self, File, TryLockError},
    hash::{BuildHasher, Hasher},
    io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use crate::{SandboxError, manifest::Manifest};

const LOCK_FILE: &str = "lock";
const MANIFEST_FILE: &str = "manifest";
const KEEP_EXTENSION: &str = "keep";
/// A folder with no lock file yet is a run still being made; it is stale only after this long.
const UNLOCKED_GRACE: Duration = Duration::from_secs(120);

/// The folder run folders live in.
#[derive(Clone, Debug)]
pub struct RunRoot {
    path: PathBuf,
    /// Whether each run gets an AppContainer profile of its own. Clones share it, so what the
    /// backend's probe finds holds for the runs its caller makes.
    #[cfg(windows)]
    own_profiles: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl RunRoot {
    #[must_use]
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            #[cfg(windows)]
            own_profiles: std::sync::Arc::default(),
        }
    }

    /// Whether the runs made here get an AppContainer profile each, not the shared one with a
    /// capability of the run's own.
    #[cfg(windows)]
    pub(crate) fn has_own_profiles(&self) -> bool {
        self.own_profiles.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Gives every run made here (and in this root's clones) from now on an AppContainer profile of
    /// its own, or stops that. The backend's probe decides it; the tests force it.
    #[cfg(windows)]
    pub fn use_own_profiles(&self, own: bool) {
        self.own_profiles
            .store(own, std::sync::atomic::Ordering::SeqCst);
    }

    /// A cache folder on disk, not the system temporary folder (a tmpfs on many systems, where
    /// the copy would sit in memory): `$XDG_CACHE_HOME/imperium-sandbox`, else
    /// `~/.cache/imperium-sandbox`; `%LOCALAPPDATA%\imperium-sandbox` on Windows and
    /// `~/Library/Caches/imperium-sandbox` on macOS.
    #[must_use]
    pub fn default_path() -> Option<PathBuf> {
        let base = if cfg!(windows) {
            std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
        } else if cfg!(target_os = "macos") {
            std::env::home_dir().map(|home| home.join("Library").join("Caches"))
        } else {
            std::env::var_os("XDG_CACHE_HOME")
                .filter(|dir| !dir.is_empty())
                .map(PathBuf::from)
                .or_else(|| std::env::home_dir().map(|home| home.join(".cache")))
        }?;
        Some(base.join("imperium-sandbox"))
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn ensure(&self) -> io::Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt as _;
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&self.path)
        }
        #[cfg(not(unix))]
        {
            fs::create_dir_all(&self.path)
        }
    }
}

/// The folders of one run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunPaths {
    /// The run folder itself; never bound into a sandbox.
    pub folder: PathBuf,
    pub workspace: PathBuf,
    pub home: PathBuf,
    pub tmp: PathBuf,
}

/// One run's folder. Dropping it deletes the folder (success, failure, timeout or a client
/// that went away); a crash leaves it for [`sweep`].
#[derive(Debug)]
pub struct Run {
    id: String,
    paths: RunPaths,
    lock: Option<File>,
    /// The run's own folders, held open so that no command can replace them.
    #[cfg(windows)]
    pinned: Vec<File>,
    discard_on_drop: bool,
}

fn random_id() -> String {
    // `RandomState` is seeded by the OS; two of them give 128 bits.
    let mut id = String::with_capacity(32);
    for _ in 0..2 {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u128(
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_nanos()),
        );
        hasher.write_u32(std::process::id());
        id.push_str(&format!("{:016x}", hasher.finish()));
    }
    id
}

impl Run {
    /// Makes a fresh run folder under `root` and takes its lock.
    ///
    /// # Errors
    ///
    /// An I/O error when the folder or its lock cannot be made.
    pub fn create(root: &RunRoot) -> Result<Self, SandboxError> {
        root.ensure().map_err(|error| {
            SandboxError::io(format!("creating {}", root.path.display()), error)
        })?;
        let (id, folder) = loop {
            let id = random_id();
            let folder = root.path.join(&id);
            match fs::create_dir(&folder) {
                Ok(()) => break (id, folder),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => {
                    return Err(SandboxError::io(
                        format!("creating {}", folder.display()),
                        error,
                    ));
                }
            }
        };
        let paths = RunPaths {
            workspace: folder.join("workspace"),
            home: folder.join("home"),
            tmp: folder.join("tmp"),
            folder,
        };
        let mut run = Self {
            id,
            paths,
            lock: None,
            #[cfg(windows)]
            pinned: Vec::new(),
            discard_on_drop: true,
        };
        // While it is empty, so that everything made in it later inherits the access list.
        #[cfg(windows)]
        crate::windows::secure(&run.paths.folder, &run.id, root.has_own_profiles())
            .map_err(|error| SandboxError::io("closing the run folder to others", error))?;
        let lock = create_lock(&run.paths.folder.join(LOCK_FILE))
            .map_err(|error| SandboxError::io("creating the run's lock", error))?;
        lock.try_lock()
            .map_err(|error| SandboxError::io("taking the run's lock", io::Error::other(error)))?;
        run.lock = Some(lock);
        for dir in [&run.paths.workspace, &run.paths.home, &run.paths.tmp] {
            fs::create_dir(dir)
                .map_err(|error| SandboxError::io(format!("creating {}", dir.display()), error))?;
        }
        #[cfg(windows)]
        {
            run.pinned = crate::windows::pin(&run.paths, &run.id, root.has_own_profiles())
                .map_err(|error| SandboxError::io("holding the run's folders", error))?;
        }
        Ok(run)
    }

    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    #[must_use]
    pub fn paths(&self) -> &RunPaths {
        &self.paths
    }

    /// Writes the copy's starting manifest into the run folder (outside `workspace/`, so a
    /// sandboxed command never sees it).
    ///
    /// # Errors
    ///
    /// An I/O error.
    pub fn write_manifest(&self, manifest: &Manifest) -> Result<(), SandboxError> {
        fs::write(self.paths.folder.join(MANIFEST_FILE), manifest.to_text())
            .map_err(|error| SandboxError::io("writing the run's manifest", error))
    }

    /// Deletes the run folder now, releasing the lock first.
    ///
    /// # Errors
    ///
    /// An I/O error when the folder cannot be removed (the next [`sweep`] retries).
    pub fn discard(mut self) -> Result<(), SandboxError> {
        self.discard_on_drop = false;
        self.release();
        remove_folder(&self.paths.folder).map_err(|error| {
            SandboxError::io(format!("removing {}", self.paths.folder.display()), error)
        })
    }

    /// Keeps the folder for debugging (`--sandbox-keep`): [`sweep`] leaves it alone while the
    /// marker `<run id>.keep` is beside it. Returns the folder's path.
    ///
    /// # Errors
    ///
    /// An I/O error when the marker cannot be written.
    pub fn keep(mut self) -> Result<PathBuf, SandboxError> {
        fs::write(keep_marker(&self.paths.folder), b"")
            .map_err(|error| SandboxError::io("marking the run kept", error))?;
        self.discard_on_drop = false;
        Ok(self.paths.folder.clone())
    }

    /// Lets go of the lock and the run's folders, so that they can be removed.
    fn release(&mut self) {
        self.lock = None;
        #[cfg(windows)]
        self.pinned.clear();
    }
}

/// The file that says the run whose folder is `folder` was kept.
fn keep_marker(folder: &Path) -> PathBuf {
    folder.with_extension(KEEP_EXTENSION)
}

/// Opens a run's lock file to see whether it is held. A command may have made the file read-only
/// (on Windows it may change the run folder), and reading is enough to try the lock.
fn open_lock(path: &Path) -> io::Result<File> {
    File::options()
        .read(true)
        .write(true)
        .open(path)
        .or_else(|_| File::open(path))
}

/// Makes the run's lock file.
#[cfg(not(windows))]
fn create_lock(path: &Path) -> io::Result<File> {
    File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .open(path)
}

/// Makes the run's lock file, which a command of the run cannot remove.
#[cfg(windows)]
fn create_lock(path: &Path) -> io::Result<File> {
    crate::windows::create_held(path)
}

impl Drop for Run {
    fn drop(&mut self) {
        if self.discard_on_drop {
            self.release();
            let _ = remove_folder(&self.paths.folder);
        }
    }
}

fn remove_folder(folder: &Path) -> io::Result<()> {
    // First, so that the folder stays for the next sweep when this fails.
    #[cfg(windows)]
    crate::windows::forget_profile(folder)?;
    let remove = || match fs::remove_dir_all(folder) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    };
    // Few runs need the walk that opens closed folders.
    remove().or_else(|_| {
        open_up(folder);
        remove()
    })
}

/// How deep [`open_up`] goes: it holds one descriptor per level.
#[cfg(unix)]
const OPEN_UP_DEPTH: usize = 256;

/// Gives the owner read, write and search permission on every folder under `folder` (and on
/// `folder`), so that a command that ran `chmod 000` on a folder in its copy cannot keep the run
/// folder from being removed. The walk holds a descriptor for each folder it is in and reaches
/// every entry relative to it with `O_NOFOLLOW` and `O_DIRECTORY`, so a link is never followed
/// and only a folder's own mode changes. Folders deeper than [`OPEN_UP_DEPTH`] are left as they
/// are (their removal then fails, and the next sweep retries).
#[cfg(unix)]
fn open_up(folder: &Path) {
    use std::os::unix::ffi::OsStrExt as _;
    let Ok(root) = std::ffi::CString::new(folder.as_os_str().as_bytes()) else {
        return;
    };
    owner_rwx(rustix::fs::CWD, &root);
    let Some(top) = open_folder(rustix::fs::CWD, &root) else {
        return;
    };
    // Each level: the folder's descriptor and the folders in it not yet visited.
    let mut stack = vec![(subfolders(&top), top)];
    loop {
        let depth = stack.len();
        let Some((names, dir)) = stack.last_mut() else {
            break;
        };
        let Some(name) = names.pop() else {
            stack.pop();
            continue;
        };
        owner_rwx(&*dir, &name);
        let child = if depth < OPEN_UP_DEPTH {
            open_folder(&*dir, &name)
        } else {
            None
        };
        if let Some(child) = child {
            stack.push((subfolders(&child), child));
        }
    }
}

/// Opens the folder `name` in `dir` for reading, never through a link.
#[cfg(unix)]
fn open_folder(dir: impl rustix::fd::AsFd, name: &std::ffi::CStr) -> Option<rustix::fd::OwnedFd> {
    use rustix::fs::{Mode, OFlags};
    rustix::fs::openat(
        dir,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()
}

/// The names of the folders (not links) in `dir`.
#[cfg(unix)]
fn subfolders(dir: &rustix::fd::OwnedFd) -> Vec<std::ffi::CString> {
    use rustix::fs::{AtFlags, FileType};
    let Ok(entries) = rustix::fs::Dir::read_from(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| {
            let name = entry.file_name().to_bytes();
            name != b"." && name != b".."
        })
        .filter(|entry| match entry.file_type() {
            FileType::Directory => true,
            // A file system that does not say: ask, without following a link.
            FileType::Unknown => {
                rustix::fs::statat(dir, entry.file_name(), AtFlags::SYMLINK_NOFOLLOW)
                    .is_ok_and(|stat| FileType::from_raw_mode(stat.st_mode) == FileType::Directory)
            }
            _ => false,
        })
        .map(|entry| entry.file_name().to_owned())
        .collect()
}

/// Adds read, write and search for the owner to the folder `name` in `dir`, if it is a folder.
/// On Linux the folder is pinned with an `O_PATH` descriptor (opened with `O_NOFOLLOW`) and
/// changed through `/proc/self/fd`, since `fchmodat` cannot refuse a link there.
#[cfg(target_os = "linux")]
#[allow(clippy::unnecessary_cast)]
fn owner_rwx(dir: impl rustix::fd::AsFd, name: &std::ffi::CStr) {
    use rustix::fd::AsRawFd as _;
    use rustix::fs::{AtFlags, Mode, OFlags};
    let Ok(pinned) = rustix::fs::openat(
        dir,
        name,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    ) else {
        return;
    };
    let Ok(stat) = rustix::fs::fstat(&pinned) else {
        return;
    };
    let mode = (stat.st_mode as u32) & 0o7777;
    if mode & 0o700 != 0o700 {
        let path = format!("/proc/self/fd/{}", pinned.as_raw_fd());
        let _ = rustix::fs::chmodat(
            rustix::fs::CWD,
            path.as_str(),
            Mode::from_raw_mode((mode | 0o700) as rustix::fs::RawMode),
            AtFlags::empty(),
        );
    }
}

/// Adds read, write and search for the owner to the folder `name` in `dir`, if it is a folder,
/// with `fchmodat(AT_SYMLINK_NOFOLLOW)`.
#[cfg(all(unix, not(target_os = "linux")))]
#[allow(clippy::unnecessary_cast)]
fn owner_rwx(dir: impl rustix::fd::AsFd, name: &std::ffi::CStr) {
    use rustix::fs::{AtFlags, FileType, Mode};
    let dir = dir.as_fd();
    let Ok(stat) = rustix::fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) else {
        return;
    };
    if FileType::from_raw_mode(stat.st_mode) != FileType::Directory {
        return;
    }
    let mode = (stat.st_mode as u32) & 0o7777;
    if mode & 0o700 != 0o700 {
        let _ = rustix::fs::chmodat(
            dir,
            name,
            Mode::from_raw_mode((mode | 0o700) as rustix::fs::RawMode),
            AtFlags::SYMLINK_NOFOLLOW,
        );
    }
}

#[cfg(windows)]
use crate::windows::open_up;

/// What a run folder's lock says.
enum LockState {
    /// A live run holds it.
    Held,
    /// No live run does.
    Free,
    /// There is none: the run is still being made, or its last command removed the lock.
    Missing,
    /// It could not be tried; the next sweep does.
    Unknown,
}

/// Reads the state of the lock at `path`. While a run lives it holds a plain file there, which its
/// commands can neither replace nor close to the user. Once it is killed they may (on Windows, for
/// the moment they outlive it), so anything else there is no live run's.
fn lock_state(path: &Path) -> LockState {
    if fs::symlink_metadata(path).is_ok_and(|meta| !meta.is_file()) {
        return LockState::Free;
    }
    match open_lock(path) {
        Ok(lock) => match lock.try_lock() {
            Ok(()) => LockState::Free,
            Err(TryLockError::WouldBlock) => LockState::Held,
            Err(TryLockError::Error(_)) => LockState::Unknown,
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => LockState::Missing,
        // On Unix it may be the lock of another user's live run.
        Err(error) if cfg!(windows) && error.kind() == io::ErrorKind::PermissionDenied => {
            LockState::Free
        }
        Err(_) => LockState::Unknown,
    }
}

/// Whether a folder last changed at `modified` is too old to be a run still being made. A time as far
/// ahead of the clock counts too: a command may set it.
fn is_past_grace(modified: SystemTime) -> bool {
    let distance = modified.elapsed().unwrap_or_else(|ahead| ahead.duration());
    distance > UNLOCKED_GRACE
}

/// What a sweep did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Swept {
    /// The folders removed.
    pub removed: Vec<PathBuf>,
    /// How many folders a live run still holds locked.
    pub locked: usize,
}

/// Removes the run folders whose lock is no longer held (a crashed daemon or wrapper left
/// them). A folder whose run holds its lock, or that was kept for debugging, stays.
///
/// # Errors
///
/// An I/O error when the run root cannot be read; a folder that cannot be removed is left for
/// the next sweep.
pub fn sweep(root: &RunRoot) -> io::Result<Swept> {
    let mut swept = Swept::default();
    let entries = match fs::read_dir(&root.path) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(swept),
        Err(error) => return Err(error),
    };
    for entry in entries.flatten() {
        let folder = entry.path();
        let Ok(meta) = fs::symlink_metadata(&folder) else {
            continue;
        };
        if !meta.is_dir() {
            // A failure leaves the marker for the next sweep.
            #[cfg(windows)]
            let _ = crate::windows::forget_orphan(&folder);
            continue;
        }
        if keep_marker(&folder).exists() {
            continue;
        }
        let stale = match lock_state(&folder.join(LOCK_FILE)) {
            LockState::Free => true,
            LockState::Held => {
                swept.locked += 1;
                false
            }
            // Not locked yet: a run still being made, unless it has sat that way for a while.
            LockState::Missing => meta.modified().is_ok_and(is_past_grace),
            LockState::Unknown => false,
        };
        if stale && remove_folder(&folder).is_ok() {
            swept.removed.push(folder);
        }
    }
    Ok(swept)
}
