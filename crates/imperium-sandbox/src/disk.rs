//! The disk cap: the run folder may grow to a cap, counted from its starting size up. Where the
//! OS cannot enforce it (`RLIMIT_FSIZE` limits one file, not a folder), the size is polled.
//!
//! The poll is a bound on runaway growth, not an exact quota: each entry counts at least one
//! 4 KiB block (so a flood of empty files or folders adds up), the size is read every
//! [`DISK_POLL_INTERVAL`] (so a command can pass the cap by what it writes between two reads), and
//! a folder the poll cannot read (one the command made unreadable with `chmod`) counts as past the
//! cap, since nothing under it could be counted.

use std::{
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, PoisonError,
        mpsc::{self, RecvTimeoutError},
    },
    thread::JoinHandle,
    time::Duration,
};

use serde::Serialize;

/// How often the run folder's size is read.
pub const DISK_POLL_INTERVAL: Duration = Duration::from_secs(2);

/// The least a file, folder or link counts for in [`folder_size`]: one 4 KiB block, which is
/// what most file systems spend on an inode's data at the least.
pub const BLOCK_BYTES: u64 = 4096;

/// A command tree ended because the run folder passed its cap.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DiskLimit {
    /// Always `disk`.
    pub limit: &'static str,
    /// The cap, in bytes.
    pub value_bytes: u64,
    /// The size the poll saw (up to the unreadable folder, if there was one).
    pub observed_bytes: u64,
    /// A folder in the run the poll could not read, which counts as past the cap.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unreadable: Option<PathBuf>,
}

/// What [`folder_size`] counted.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FolderSize {
    /// Every entry's length rounded up to whole [`BLOCK_BYTES`] blocks, at least one block each.
    pub bytes: u64,
    /// The first folder (or entry) that could not be read; the count stopped there.
    pub unreadable: Option<PathBuf>,
}

impl FolderSize {
    /// Whether this is past `cap_bytes`: larger, or not fully readable.
    #[must_use]
    pub fn exceeds(&self, cap_bytes: u64) -> bool {
        self.unreadable.is_some() || self.bytes > cap_bytes
    }
}

/// What one entry of `len` bytes counts for.
fn charge(len: u64) -> u64 {
    len.div_ceil(BLOCK_BYTES).max(1).saturating_mul(BLOCK_BYTES)
}

/// The size of everything under `folder` (not counting `folder` itself), links counted as
/// themselves and never followed. An entry that vanished while it was read is skipped; one that
/// cannot be read for any other reason (a folder without read or search permission) ends the
/// count and is named in [`FolderSize::unreadable`].
#[must_use]
pub fn folder_size(folder: &Path) -> FolderSize {
    let mut size = FolderSize::default();
    let mut pending: Vec<PathBuf> = vec![folder.to_path_buf()];
    let gone = |error: &io::Error| error.kind() == io::ErrorKind::NotFound;
    while let Some(dir) = pending.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if gone(&error) => continue,
            Err(_) => {
                size.unreadable = Some(dir);
                return size;
            }
        };
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) if gone(&error) => continue,
                Err(_) => {
                    size.unreadable = Some(dir);
                    return size;
                }
            };
            let path = entry.path();
            let meta = match std::fs::symlink_metadata(&path) {
                Ok(meta) => meta,
                Err(error) if gone(&error) => continue,
                Err(_) => {
                    size.unreadable = Some(path);
                    return size;
                }
            };
            size.bytes = size.bytes.saturating_add(charge(meta.len()));
            if meta.is_dir() {
                pending.push(path);
            }
        }
    }
    size
}

/// Polls a run folder's size until it is dropped, and calls `on_exceeded` once if the folder
/// grows past the cap or holds a folder the poll cannot read.
pub struct DiskWatcher {
    hit: Arc<Mutex<Option<DiskLimit>>>,
    stop: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl DiskWatcher {
    /// Starts polling `folder` every `interval`; `cap_bytes` is the most it may hold in total, as
    /// [`folder_size`] counts it (its starting size plus the growth the caller allows).
    pub fn start(
        folder: PathBuf,
        cap_bytes: u64,
        interval: Duration,
        on_exceeded: impl FnOnce(DiskLimit) + Send + 'static,
    ) -> Self {
        let hit = Arc::new(Mutex::new(None));
        let (stop, stopped) = mpsc::channel::<()>();
        let seen = Arc::clone(&hit);
        let thread = std::thread::spawn(move || {
            let mut on_exceeded = Some(on_exceeded);
            loop {
                let observed = folder_size(&folder);
                if observed.exceeds(cap_bytes) {
                    let limit = DiskLimit {
                        limit: "disk",
                        value_bytes: cap_bytes,
                        observed_bytes: observed.bytes,
                        unreadable: observed.unreadable,
                    };
                    *seen.lock().unwrap_or_else(PoisonError::into_inner) = Some(limit.clone());
                    if let Some(callback) = on_exceeded.take() {
                        callback(limit);
                    }
                    return;
                }
                // A sleep that ends the moment the watcher is dropped.
                match stopped.recv_timeout(interval) {
                    Err(RecvTimeoutError::Timeout) => {}
                    Ok(()) | Err(RecvTimeoutError::Disconnected) => return,
                }
            }
        });
        Self {
            hit,
            stop: Some(stop),
            thread: Some(thread),
        }
    }

    /// The limit the poll saw crossed, if it has.
    #[must_use]
    pub fn exceeded(&self) -> Option<DiskLimit> {
        self.hit
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl Drop for DiskWatcher {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
