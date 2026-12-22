//! One lock per file, shared by every writer in the daemon.
//!
//! The agents' `write_file` and `edit_file`, the user's saves (`files.write`), `session.rewind`
//! and `session.review_hunk`'s revert all change files the others may be changing, so they take
//! the file's lock around their read and write. The lock is an async mutex per **lock key**,
//! held weakly so the table does not grow: an entry lives only while someone holds or waits on it.
//!
//! The key is the **final path of an opened handle**, not the requested spelling (two spellings
//! of one file would get two locks) and not the file's identity (an atomic replace changes it):
//! on Linux the target of `/proc/self/fd/<n>`, on macOS `fcntl(F_GETPATH)`, on Windows
//! `GetFinalPathNameByHandleW` with normalised names; folded to lower case on Windows and macOS,
//! whose volumes usually ignore case. For a file that does not exist yet it is the final path of
//! its nearest existing ancestor joined with the remaining names, so two spellings of a missing
//! file in a missing folder get one key.
//!
//! A lock is never held while waiting for another: [`lock_many`] takes every key in sorted order
//! with a try-lock, and when one is busy lets everything go, waits for that one to be free and
//! starts again. Two multi-file operations therefore cannot deadlock, and a rewind never holds a
//! file while a tool that has another of its files runs on.

use std::collections::HashMap;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};
use std::time::Duration;

use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

/// What a file is called to its lock: its final path, folded where the volume ignores case.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LockKey(String);

impl LockKey {
    /// The key as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn of_path(path: &Path) -> Self {
        let text = plain(path).to_string_lossy().into_owned();
        Self(fold(&text))
    }
}

/// Folds a final path the way the platform's volumes compare names.
fn fold(text: &str) -> String {
    if cfg!(any(windows, target_os = "macos")) {
        text.to_lowercase().replace('\\', "/")
    } else {
        text.to_owned()
    }
}

/// Whether two final paths name the same place, compared the way the platform's volumes compare
/// names ([`fold`]): exactly on Linux, so two names that differ only in case are two places
/// there, and folded where the file system folds case.
#[must_use]
pub fn same_place(a: &Path, b: &Path) -> bool {
    fold(&plain(a).to_string_lossy()) == fold(&plain(b).to_string_lossy())
}

/// The path without Windows' `\\?\` form (`\\?\UNC\server\share` becomes `\\server\share`).
#[must_use]
pub fn plain(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

/// The path an open handle was reached by, as the operating system now names it: every link
/// resolved, in the case it is stored in.
///
/// # Errors
/// When the system cannot say (a handle on a deleted file, a path too long for the call).
pub fn final_path(file: &std::fs::File) -> io::Result<PathBuf> {
    imp::final_path(file)
}

#[cfg(target_os = "linux")]
mod imp {
    use std::io;
    use std::os::fd::AsRawFd;
    use std::path::PathBuf;

    pub(super) fn final_path(file: &std::fs::File) -> io::Result<PathBuf> {
        std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))
    }
}

#[cfg(all(unix, not(target_os = "linux")))]
mod imp {
    use std::io;
    use std::path::PathBuf;

    pub(super) fn final_path(file: &std::fs::File) -> io::Result<PathBuf> {
        use std::os::unix::ffi::OsStringExt;
        let path = rustix::fs::getpath(file)?;
        Ok(PathBuf::from(std::ffi::OsString::from_vec(
            path.into_bytes(),
        )))
    }
}

#[cfg(windows)]
mod imp {
    use std::io;
    use std::path::PathBuf;

    pub(super) fn final_path(file: &std::fs::File) -> io::Result<PathBuf> {
        winx::file::get_file_path(file)
    }
}

/// Opens an existing file or folder for its final path only: nothing is read or written, a
/// pipe is never opened (it would wait for a writer), and on Windows a folder opens too.
fn open_for_path(path: &Path) -> io::Result<std::fs::File> {
    let metadata = std::fs::metadata(path)?;
    if !(metadata.is_file() || metadata.is_dir()) {
        return Err(io::Error::other("not a regular file or folder"));
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_BACKUP_SEMANTICS: a folder can be opened.
        options.custom_flags(0x0200_0000);
    }
    options.open(path)
}

/// The lock key of `path`: the final path of the file, or of its nearest existing ancestor
/// joined with the names that do not exist yet.
///
/// # Errors
/// When no ancestor can be opened.
pub fn key_for(path: &Path) -> io::Result<LockKey> {
    let mut missing: Vec<&std::ffi::OsStr> = Vec::new();
    let mut at = path;
    loop {
        match open_for_path(at) {
            Ok(file) => {
                if missing.is_empty()
                    && let Some(key) = identity_key(&file)
                {
                    return Ok(key);
                }
                let mut full = final_path(&file)?;
                for name in missing.iter().rev() {
                    full.push(name);
                }
                return Ok(LockKey::of_path(&full));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let Some(parent) = at.parent() else {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "no part of the path exists",
            ));
        };
        match at.components().next_back() {
            Some(Component::Normal(name)) => missing.push(name),
            Some(Component::CurDir) => {}
            _ => {
                return Err(io::Error::other(
                    "the path is not made of plain names below an existing folder",
                ));
            }
        }
        at = parent;
    }
}

/// The lock key of a file already open (its own final path).
///
/// # Errors
/// When the system cannot name the file.
pub fn key_of_open(file: &std::fs::File) -> io::Result<LockKey> {
    if let Some(key) = identity_key(file) {
        return Ok(key);
    }
    Ok(LockKey::of_path(&final_path(file)?))
}

/// The lock key of a file that does not exist, from its folder's final path and its name.
#[must_use]
pub fn key_of_place(place: &Path) -> LockKey {
    LockKey::of_path(place)
}

/// Opens the very file `file` is open on again, for writing: by handle, so whatever its name now
/// leads to is not touched. Nothing is truncated.
///
/// # Errors
/// When the file is read-only, denies the user writing, or is held by a program that does not
/// share it.
#[cfg(windows)]
pub fn reopen_for_write(file: &std::fs::File) -> io::Result<std::fs::File> {
    use std::os::windows::io::AsHandle;
    use winx::file::{AccessMode, Flags, ShareMode, reopen_file};
    reopen_file(
        file.as_handle(),
        AccessMode::FILE_GENERIC_WRITE | AccessMode::FILE_READ_ATTRIBUTES,
        ShareMode::FILE_SHARE_READ | ShareMode::FILE_SHARE_WRITE | ShareMode::FILE_SHARE_DELETE,
        Flags::empty(),
    )
}

/// A file with several names has one lock whichever name reached it (macOS' path of a handle may
/// be any of them): its device and inode.
fn identity_key(file: &std::fs::File) -> Option<LockKey> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let metadata = file.metadata().ok()?;
        (metadata.is_file() && metadata.nlink() > 1)
            .then(|| LockKey(format!("id:{:x}:{:x}", metadata.dev(), metadata.ino())))
    }
    #[cfg(not(unix))]
    {
        let _ = file;
        None
    }
}

type Table = Mutex<HashMap<LockKey, Weak<AsyncMutex<()>>>>;

fn table() -> &'static Table {
    static TABLE: OnceLock<Table> = OnceLock::new();
    TABLE.get_or_init(Table::default)
}

/// The mutex of `key`, made if nobody holds or waits on it. Dead entries are dropped on the way.
fn mutex_of(key: &LockKey) -> Arc<AsyncMutex<()>> {
    let mut table = table().lock().unwrap_or_else(PoisonError::into_inner);
    table.retain(|_, weak| weak.strong_count() > 0);
    if let Some(live) = table.get(key).and_then(Weak::upgrade) {
        return live;
    }
    let fresh = Arc::new(AsyncMutex::new(()));
    table.insert(key.clone(), Arc::downgrade(&fresh));
    fresh
}

/// How many keys are held or waited on now; zero when every operation has finished.
#[must_use]
pub fn live_keys() -> usize {
    let mut table = table().lock().unwrap_or_else(PoisonError::into_inner);
    table.retain(|_, weak| weak.strong_count() > 0);
    table.len()
}

/// Whether `key` is held or waited on now.
#[must_use]
pub fn holds(key: &LockKey) -> bool {
    table()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(key)
        .is_some_and(|weak| weak.strong_count() > 0)
}

/// A held lock, let go when dropped.
#[derive(Debug)]
pub struct FileGuard {
    _held: OwnedMutexGuard<()>,
}

/// Several held locks (let go together when dropped).
#[derive(Debug)]
pub struct FileGuards {
    _held: Vec<OwnedMutexGuard<()>>,
}

/// The lock of `key` was not free in time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the file is being changed by something else; try again in a moment")]
pub struct Busy;

/// Waits for the lock of `key`.
pub async fn lock(key: &LockKey) -> FileGuard {
    FileGuard {
        _held: mutex_of(key).lock_owned().await,
    }
}

/// Waits at most `wait` for the lock of `key`.
///
/// # Errors
/// [`Busy`] when it was not free in time.
pub async fn lock_within(key: &LockKey, wait: Duration) -> Result<FileGuard, Busy> {
    match tokio::time::timeout(wait, mutex_of(key).lock_owned()).await {
        Ok(held) => Ok(FileGuard { _held: held }),
        Err(_) => Err(Busy),
    }
}

fn sorted(keys: &[LockKey]) -> Vec<LockKey> {
    let mut keys = keys.to_vec();
    keys.sort();
    keys.dedup();
    keys
}

/// Takes every key, in sorted order. When one is busy everything taken so far is let go, the
/// busy one is waited for (holding nothing) and the whole set is tried again.
pub async fn lock_many(keys: &[LockKey]) -> FileGuards {
    let keys = sorted(keys);
    loop {
        let mut held = Vec::with_capacity(keys.len());
        let mut busy = None;
        for key in &keys {
            let mutex = mutex_of(key);
            match mutex.try_lock_owned() {
                Ok(guard) => held.push(guard),
                Err(_) => {
                    busy = Some(key.clone());
                    break;
                }
            }
        }
        match busy {
            None => return FileGuards { _held: held },
            Some(key) => {
                drop(held);
                drop(lock(&key).await);
            }
        }
    }
}

/// [`lock_many`] for a thread that is not an async worker (`spawn_blocking` or a plain thread).
///
/// # Panics
/// When called from an async worker, as tokio's blocking lock does.
#[must_use]
pub fn lock_many_blocking(keys: &[LockKey]) -> FileGuards {
    let keys = sorted(keys);
    loop {
        let mut held = Vec::with_capacity(keys.len());
        let mut busy = None;
        for key in &keys {
            match mutex_of(key).try_lock_owned() {
                Ok(guard) => held.push(guard),
                Err(_) => {
                    busy = Some(key.clone());
                    break;
                }
            }
        }
        match busy {
            None => return FileGuards { _held: held },
            Some(key) => {
                drop(held);
                drop(mutex_of(&key).blocking_lock_owned());
            }
        }
    }
}

/// Barriers for tests: a test installs a hook at a named point and the code that reaches the
/// point with a matching path parks there until the test releases it. Without the `test-hooks`
/// feature [`park`] does nothing.
pub mod hooks {
    #[cfg(not(feature = "test-hooks"))]
    use std::path::Path;

    /// Parks here when a test installed a hook at `point` for a path containing its needle.
    #[cfg(not(feature = "test-hooks"))]
    #[inline(always)]
    pub async fn park(_point: &'static str, _path: &Path) {}

    /// Like [`park`], for code that is not async (it blocks the thread).
    #[cfg(not(feature = "test-hooks"))]
    #[inline(always)]
    pub fn park_blocking(_point: &'static str, _path: &Path) {}

    /// Whether a test made the step named `point` fail for a path containing its needle, by
    /// installing a hook there. Such a point never parks.
    #[cfg(not(feature = "test-hooks"))]
    #[inline(always)]
    #[must_use]
    pub fn fails(_point: &'static str, _path: &Path) -> bool {
        false
    }

    #[cfg(feature = "test-hooks")]
    pub use enabled::*;

    #[cfg(feature = "test-hooks")]
    mod enabled {
        use std::path::Path;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, Mutex, PoisonError};
        use std::time::Duration;

        #[derive(Debug)]
        struct State {
            arrived: AtomicBool,
            released: AtomicBool,
        }

        struct Entry {
            point: &'static str,
            needle: String,
            state: Arc<State>,
        }

        static HOOKS: Mutex<Vec<Entry>> = Mutex::new(Vec::new());

        fn normal(text: &str) -> String {
            text.replace('\\', "/").to_lowercase()
        }

        /// A parked point a test waits on and releases; removed when dropped.
        #[derive(Debug)]
        pub struct Hook {
            point: &'static str,
            needle: String,
            state: Arc<State>,
        }

        /// Parks the first arrival at `point` whose path contains `needle` (case and slash
        /// style ignored) until [`Hook::release`].
        #[must_use]
        pub fn install(point: &'static str, needle: &str) -> Hook {
            let state = Arc::new(State {
                arrived: AtomicBool::new(false),
                released: AtomicBool::new(false),
            });
            let needle = normal(needle);
            HOOKS
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(Entry {
                    point,
                    needle: needle.clone(),
                    state: Arc::clone(&state),
                });
            Hook {
                point,
                needle,
                state,
            }
        }

        impl Hook {
            /// Waits until the code under test has reached the point.
            pub async fn arrived(&self) {
                let deadline = std::time::Instant::now() + Duration::from_secs(60);
                while !self.state.arrived.load(Ordering::SeqCst) {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "nothing reached {}",
                        self.point
                    );
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
            }

            /// Whether the point was reached.
            #[must_use]
            pub fn has_arrived(&self) -> bool {
                self.state.arrived.load(Ordering::SeqCst)
            }

            /// Lets the parked code go on (and any later arrival pass at once).
            pub fn release(&self) {
                self.state.released.store(true, Ordering::SeqCst);
            }
        }

        impl Drop for Hook {
            fn drop(&mut self) {
                self.release();
                HOOKS
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .retain(|entry| !(entry.point == self.point && entry.needle == self.needle));
            }
        }

        fn find(point: &'static str, path: &Path) -> Option<Arc<State>> {
            let text = normal(&path.to_string_lossy());
            HOOKS
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .find(|entry| entry.point == point && text.contains(&entry.needle))
                .map(|entry| Arc::clone(&entry.state))
        }

        /// See the module's documentation.
        pub async fn park(point: &'static str, path: &Path) {
            let Some(state) = find(point, path) else {
                return;
            };
            if state.released.load(Ordering::SeqCst) {
                return;
            }
            state.arrived.store(true, Ordering::SeqCst);
            while !state.released.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        }

        /// Whether a hook is installed at `point` for `path`: the step it names then fails.
        #[must_use]
        pub fn fails(point: &'static str, path: &Path) -> bool {
            find(point, path).is_some()
        }

        /// Like [`park`] for code that is not async.
        pub fn park_blocking(point: &'static str, path: &Path) {
            let Some(state) = find(point, path) else {
                return;
            };
            if state.released.load(Ordering::SeqCst) {
                return;
            }
            state.arrived.store(true, Ordering::SeqCst);
            while !state.released.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_file_in_a_missing_folder_is_keyed_by_its_nearest_existing_ancestor() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let a = key_for(&base.join("new/dir/x.txt")).unwrap();
        let b = key_for(&base.join("new").join("dir").join("x.txt")).unwrap();
        assert_eq!(a, b);
        std::fs::create_dir_all(base.join("new/dir")).unwrap();
        std::fs::write(base.join("new/dir/x.txt"), "x").unwrap();
        // The same key once the file exists: the name does not change what it is called.
        assert_eq!(key_for(&base.join("new/dir/x.txt")).unwrap(), a);
        // Case-insensitive volumes (Windows, usually macOS) give one key to both spellings.
        if cfg!(any(windows, target_os = "macos"))
            && std::fs::metadata(base.join("NEW/DIR/X.TXT")).is_ok()
        {
            assert_eq!(key_for(&base.join("NEW/DIR/X.TXT")).unwrap(), a);
            assert_eq!(key_for(&base.join("NEW/dir/y.txt")).unwrap(), {
                key_for(&base.join("new/dir/y.txt")).unwrap()
            });
        }
    }

    /// The key of a place that does not exist is the one its file gets once it does.
    #[test]
    fn a_place_and_the_file_made_there_have_one_key() {
        let dir = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(dir.path()).unwrap();
        let place = key_of_place(&base.join("New.txt"));
        assert_eq!(key_for(&base.join("New.txt")).unwrap(), place);
        std::fs::write(base.join("New.txt"), "x").unwrap();
        let file = std::fs::File::open(base.join("New.txt")).unwrap();
        assert_eq!(key_of_open(&file).unwrap(), place);
    }

    #[test]
    fn a_link_and_an_atomic_replace_keep_the_key() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        std::fs::write(base.join("a.txt"), "1").unwrap();
        let key = key_for(&base.join("a.txt")).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(base.join("a.txt"), base.join("link.txt")).unwrap();
            assert_eq!(key_for(&base.join("link.txt")).unwrap(), key);
        }
        std::fs::write(base.join("a.tmp"), "2").unwrap();
        std::fs::rename(base.join("a.tmp"), base.join("a.txt")).unwrap();
        assert_eq!(key_for(&base.join("a.txt")).unwrap(), key);
    }

    #[tokio::test]
    async fn the_table_is_empty_once_every_holder_has_finished() {
        let key = LockKey("unit:table".into());
        {
            let _one = lock(&key).await;
            assert!(live_keys() >= 1);
            assert!(lock_within(&key, Duration::from_millis(30)).await.is_err());
        }
        let other = LockKey("unit:other".into());
        let guards = lock_many(&[other.clone(), key.clone(), other.clone()]).await;
        drop(guards);
        // Other tests may hold keys of their own; these two are gone.
        let table = table().lock().unwrap();
        assert!(table.get(&key).is_none_or(|weak| weak.strong_count() == 0));
        assert!(
            table
                .get(&other)
                .is_none_or(|weak| weak.strong_count() == 0)
        );
    }

    /// Two operations that each need the same two files, named in opposite orders and started
    /// together, always finish: the keys are taken in sorted order and never held while waiting.
    #[test]
    fn opposite_orders_never_deadlock() {
        let (a, b) = (
            LockKey("unit:order:a".into()),
            LockKey("unit:order:b".into()),
        );
        let finished = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut threads = Vec::new();
        for (first, second) in [(a.clone(), b.clone()), (b.clone(), a.clone())] {
            let finished = Arc::clone(&finished);
            threads.push(std::thread::spawn(move || {
                for _ in 0..300 {
                    let held = lock_many_blocking(&[first.clone(), second.clone()]);
                    std::thread::yield_now();
                    drop(held);
                }
                finished.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }));
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while finished.load(std::sync::atomic::Ordering::SeqCst) < 2 {
            assert!(
                std::time::Instant::now() < deadline,
                "the two sets deadlocked"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        for thread in threads {
            thread.join().unwrap();
        }
        assert!(!holds(&a) && !holds(&b));
    }

    #[tokio::test]
    async fn a_set_waits_for_a_busy_key_holding_nothing() {
        let (a, b) = (LockKey("unit:set:a".into()), LockKey("unit:set:b".into()));
        let held_b = lock(&b).await;
        let waiting = tokio::spawn({
            let keys = [a.clone(), b.clone()];
            async move { drop(lock_many(&keys).await) }
        });
        tokio::time::sleep(Duration::from_millis(60)).await;
        // The set is waiting on b and holds a meanwhile only for the instant of a try.
        assert!(!waiting.is_finished());
        assert!(lock_within(&a, Duration::from_millis(500)).await.is_ok());
        drop(held_b);
        waiting.await.unwrap();
    }
}
