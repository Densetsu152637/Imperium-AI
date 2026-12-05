//! The disk cap: the run folder may grow to a cap, counted from the copy's size up. Where the OS
//! cannot enforce it (`RLIMIT_FSIZE` limits one file, not a folder), the size is polled.

use std::{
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

/// A command tree ended because the run folder passed its cap.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DiskLimit {
    /// Always `disk`.
    pub limit: &'static str,
    /// The cap, in bytes.
    pub value_bytes: u64,
    /// The size the poll saw.
    pub observed_bytes: u64,
}

/// The size of everything under `folder`, links counted as themselves and never followed.
#[must_use]
pub fn folder_size(folder: &Path) -> u64 {
    let mut total = 0u64;
    let mut pending: Vec<PathBuf> = vec![folder.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if meta.is_dir() {
                pending.push(entry.path());
            } else {
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}

/// Polls a run folder's size until it is dropped, and calls `on_exceeded` once if the folder
/// grows past the cap.
pub struct DiskWatcher {
    hit: Arc<Mutex<Option<DiskLimit>>>,
    stop: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl DiskWatcher {
    /// Starts polling `folder` every `interval`; `cap_bytes` is the most it may hold in total
    /// (the copy's size plus the growth the caller allows).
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
                if observed > cap_bytes {
                    let limit = DiskLimit {
                        limit: "disk",
                        value_bytes: cap_bytes,
                        observed_bytes: observed,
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
