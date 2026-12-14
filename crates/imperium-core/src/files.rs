//! The file pane's read-only access to a session's folders (`files.*`).
//!
//! A session's roots are exactly `Workspace::roots()` (its folders, or its worktrees when it
//! works in them) and `Workspace::scratch()`: not path grants, which are agents' permissions,
//! and not the other worktrees of a project, which belong to other sessions. When the daemon
//! creates a session it canonicalises each root once (a root that is itself a link is resolved
//! here) and records the folder's file identity with the session (`root_ids`). A root's
//! directory handle is opened on the first call that needs it, **without following a link at
//! any component**, so the check and the open are one step ([`open`]), and it must be the
//! folder that was recorded. Every file below it is opened through that held handle, which
//! refuses `..` past the root and links that leave it, so no check precedes an open.
//!
//! Open handles live in one LRU of [`MAX_HANDLES`] for the whole daemon, so loading hundreds
//! of sessions never approaches the file-descriptor limit; evicting a handle only costs a
//! re-open and a re-check. A session's handles are closed before it is archived or deleted
//! removes anything (on Windows an open handle would block the removal), and `files.*` is
//! refused for an archived session and for one that runs in a remote runtime.
//!
//! Agent deny rules do not apply here: they say what agents may touch, and this is the user's
//! viewer. Nothing in this module writes and no agent tool reaches it; the protocol methods are
//! answered only to the user's own process (`rpc/files.rs`), because the files a session can
//! reach are not all files its agents may read.

mod list;
mod locate;
mod names;
mod open;
mod read;

use std::collections::{HashMap, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant};

use cap_std::fs::Dir;
use imperium_protocol::methods::{
    FileContent, FileRoot, FileRootKind, FilesListParams, FilesListResult, FilesLocateParams,
    FilesLocateResult, FilesReadParams, SessionWorktree,
};
use imperium_tools::Workspace;
use serde::{Deserialize, Serialize};

use crate::state::DaemonState;
use open::OpenError;

pub use list::MAX_ENTRIES;
pub use read::{MAX_IMAGE, MAX_TEXT};

/// Holds the file roots of some sessions shut (see [`FileService::pause`]) until dropped.
#[derive(Debug)]
pub struct FilesPause {
    paused: Vec<Arc<SessionFiles>>,
}

impl Drop for FilesPause {
    /// Reads open their directories again on demand.
    fn drop(&mut self) {
        for files in &self.paused {
            files.paused.store(false, Ordering::SeqCst);
        }
    }
}

/// Directory handles held open at once, across every session.
pub const MAX_HANDLES: usize = 64;
/// The longest a session's close waits for the reads in progress.
const CLOSE_WAIT: Duration = Duration::from_secs(3);

/// Why a file could not be listed or read.
#[derive(Debug, thiserror::Error)]
pub enum FilesError {
    #[error("no running session {0}")]
    NoSession(String),
    #[error("session {0} is archived; its files are not shown")]
    Archived(String),
    #[error(
        "this session runs in a remote runtime; the file pane is only for sessions on this computer"
    )]
    Remote,
    #[error("the working folders are being moved; try again in a moment")]
    Moving,
    #[error("the session has no root {0}")]
    NoRoot(u32),
    #[error("{0}")]
    BadPath(String),
    #[error(
        "the folder {0} was replaced since the session started; start a new session to show it"
    )]
    Replaced(String),
    #[error("the folder {0} could not be identified when the session started ({1})")]
    Unidentified(String, String),
    #[error("{0}")]
    Unavailable(String),
    #[error("no such file")]
    Missing,
    #[error("the path leads outside the folder")]
    Outside,
    #[error("not a regular file (a folder, pipe, socket or device)")]
    NotAFile,
    #[error("could not open the file: {0}")]
    Open(String),
    #[error("could not read the file: {0}")]
    Io(io::Error),
    #[error("the read could not run: {0}")]
    Join(String),
}

/// A root as the session record keeps it: the folder as the workspace names it, the canonical
/// path it was resolved to and its file identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordedRoot {
    pub folder: String,
    pub path: String,
    pub id: String,
}

/// One folder a session is to show, before it is identified.
#[derive(Debug, Clone)]
pub(crate) struct RootSpec {
    pub path: PathBuf,
    pub kind: FileRootKind,
}

/// The roots of a workspace: its folders (a worktree where the session works on one), then its
/// scratch folder. None for a remote runtime, whose folders are not on this machine.
pub(crate) fn roots_of(workspace: &Workspace, worktrees: &[SessionWorktree]) -> Vec<RootSpec> {
    if workspace.runtime().is_some() {
        return Vec::new();
    }
    let mut roots: Vec<RootSpec> = Vec::new();
    for path in workspace.roots() {
        let shown = imperium_tools::plain_path(path);
        let kind = if worktrees.iter().any(|tree| tree.path == shown) {
            FileRootKind::Worktree
        } else {
            FileRootKind::Folder
        };
        roots.push(RootSpec {
            path: path.to_path_buf(),
            kind,
        });
    }
    if let Some(scratch) = workspace.scratch() {
        roots.push(RootSpec {
            path: scratch.to_path_buf(),
            kind: FileRootKind::Scratch,
        });
    }
    roots
}

#[derive(Debug)]
enum RootState {
    Recorded {
        canonical: PathBuf,
        identity: String,
    },
    /// The folder could not be identified when the session started; the reason.
    Unrecorded(String),
}

#[derive(Debug)]
struct Root {
    folder: String,
    label: String,
    kind: FileRootKind,
    state: Mutex<RootState>,
}

impl Root {
    fn record(&self) -> Option<RecordedRoot> {
        match &*self.state.lock().unwrap_or_else(PoisonError::into_inner) {
            RootState::Recorded {
                canonical,
                identity,
            } => Some(RecordedRoot {
                folder: self.folder.clone(),
                path: canonical.to_str()?.to_owned(),
                id: identity.clone(),
            }),
            RootState::Unrecorded(_) => None,
        }
    }
}

/// One session's roots. Operations hold the read side of `running` while they run, and none
/// starts once `closed` is set, so closing waits for the reads in progress (a bounded time) and
/// nothing opens afterwards.
#[derive(Debug)]
struct SessionFiles {
    id: String,
    remote: bool,
    roots: Vec<Root>,
    closed: AtomicBool,
    /// Set while the working folders are being moved: nothing opens, so no handle holds the
    /// old place open (see [`FileService::pause`]).
    paused: AtomicBool,
    running: RwLock<()>,
}

impl SessionFiles {
    fn records(&self) -> Vec<RecordedRoot> {
        self.roots.iter().filter_map(Root::record).collect()
    }

    /// The canonical path each root was recorded with, by index.
    fn canonicals(&self) -> Vec<Option<PathBuf>> {
        self.roots
            .iter()
            .map(
                |root| match &*root.state.lock().unwrap_or_else(PoisonError::into_inner) {
                    RootState::Recorded { canonical, .. } => Some(canonical.clone()),
                    RootState::Unrecorded(_) => None,
                },
            )
            .collect()
    }
}

type Key = (String, u32);

/// The LRU of open directory handles, most recent first.
#[derive(Debug, Default)]
struct Handles {
    open: VecDeque<(Key, Arc<Dir>)>,
}

impl Handles {
    fn get(&mut self, key: &Key) -> Option<Arc<Dir>> {
        let at = self.open.iter().position(|(held, _)| held == key)?;
        let entry = self.open.remove(at)?;
        let dir = Arc::clone(&entry.1);
        self.open.push_front(entry);
        Some(dir)
    }

    fn insert(&mut self, key: Key, dir: Arc<Dir>) {
        self.open.retain(|(held, _)| *held != key);
        while self.open.len() >= MAX_HANDLES {
            self.open.pop_back();
        }
        self.open.push_front((key, dir));
    }
}

/// The daemon's file roots and the handles open on them.
#[derive(Debug, Default)]
pub struct FileService {
    sessions: Mutex<HashMap<String, Arc<SessionFiles>>>,
    handles: Mutex<Handles>,
}

fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl FileService {
    /// Directory handles open now (at most [`MAX_HANDLES`]).
    pub fn open_handles(&self) -> usize {
        locked(&self.handles).open.len()
    }

    fn session(&self, id: &str) -> Option<Arc<SessionFiles>> {
        locked(&self.sessions).get(id).cloned()
    }

    /// Takes a session's roots on (a session already known is closed first). A root with a
    /// record in `recorded` keeps it; any other is canonicalised and identified now. Returns the
    /// records to write to the session's record.
    pub(crate) fn register(
        &self,
        session_id: &str,
        remote: bool,
        specs: Vec<RootSpec>,
        recorded: &[RecordedRoot],
    ) -> Vec<RecordedRoot> {
        self.end_session(session_id);
        let mut roots: Vec<Root> = Vec::new();
        for spec in specs {
            let folder = imperium_tools::plain_path(&spec.path);
            if roots.iter().any(|root| root.folder == folder) {
                continue;
            }
            let state = match recorded.iter().find(|known| known.folder == folder) {
                Some(known) => RootState::Recorded {
                    canonical: PathBuf::from(&known.path),
                    identity: known.id.clone(),
                },
                None => identify(&spec.path),
            };
            roots.push(Root {
                label: label(&folder, spec.kind, &roots),
                folder,
                kind: spec.kind,
                state: Mutex::new(state),
            });
        }
        let files = Arc::new(SessionFiles {
            id: session_id.to_owned(),
            remote,
            roots,
            closed: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            running: RwLock::new(()),
        });
        let records = files.records();
        locked(&self.sessions).insert(session_id.to_owned(), files);
        records
    }

    /// Closes a session's handles and forgets its roots. Nothing new opens from here on, and the
    /// reads in progress are waited for so that, when it returns, nothing of the session is open.
    ///
    /// The wait is short and bounded: a read holds a session for one file (at most a 1 MiB text
    /// read or a 10 MiB image), and this runs in the middle of archiving or deleting, which may
    /// be on an async worker, so it polls for at most [`CLOSE_WAIT`] and then goes on with a
    /// warning. A read it did not wait for keeps only its own handle until it ends.
    pub fn end_session(&self, session_id: &str) {
        let removed = locked(&self.sessions).remove(session_id);
        if let Some(files) = removed {
            files.closed.store(true, Ordering::SeqCst);
            let deadline = Instant::now() + CLOSE_WAIT;
            loop {
                match files.running.try_write() {
                    Ok(_idle) => break,
                    Err(std::sync::TryLockError::Poisoned(_)) => break,
                    Err(std::sync::TryLockError::WouldBlock) => {
                        if Instant::now() >= deadline {
                            tracing::warn!(
                                session = session_id,
                                "a file read was still running when the session's file handles were closed"
                            );
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(2));
                    }
                }
            }
        }
        self.close_handles(session_id);
    }

    /// Closes a session's open directory handles; its roots stay known and reopen on the next
    /// read.
    pub fn close_handles(&self, session_id: &str) {
        locked(&self.handles)
            .open
            .retain(|((held, _), _)| held != session_id);
    }

    /// Stops the sessions' roots from opening and closes their handles, until the returned guard
    /// is dropped: a move of the working folders holds it while it stages the data, because on
    /// Windows a handle open on the old place blocks the move, and a read must not open one
    /// again in between. Reads meanwhile answer [`FilesError::Moving`].
    pub fn pause(&self, session_ids: &[String]) -> FilesPause {
        let paused: Vec<Arc<SessionFiles>> = session_ids
            .iter()
            .filter_map(|id| self.session(id))
            .collect();
        for files in &paused {
            files.paused.store(true, Ordering::SeqCst);
            self.close_handles(&files.id);
        }
        FilesPause { paused }
    }

    /// The directory handle of root `index`, opened now when it is not held.
    fn dir(&self, files: &SessionFiles, index: u32) -> Result<(Arc<Dir>, bool), FilesError> {
        let key = (files.id.clone(), index);
        if files.paused.load(Ordering::SeqCst) {
            return Err(FilesError::Moving);
        }
        if let Some(dir) = locked(&self.handles).get(&key) {
            return Ok((dir, false));
        }
        let root = files
            .roots
            .get(index as usize)
            .ok_or(FilesError::NoRoot(index))?;
        let mut state = locked(&root.state);
        // Another read may have opened it while this one waited.
        if let Some(dir) = locked(&self.handles).get(&key) {
            return Ok((dir, false));
        }
        let RootState::Recorded {
            canonical,
            identity,
        } = &mut *state
        else {
            let RootState::Unrecorded(why) = &*state else {
                unreachable!("not recorded");
            };
            return Err(FilesError::Unidentified(root.folder.clone(), why.clone()));
        };
        let replaced = || FilesError::Replaced(root.folder.clone());
        // The recorded path must still be its own canonical path: nothing in it became a link,
        // and no folder above it was swapped for one that leads elsewhere.
        match std::fs::canonicalize(&*canonical) {
            Ok(now) if now == *canonical => {}
            Ok(_) => return Err(replaced()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(replaced()),
            Err(error) => return Err(FilesError::Open(error.to_string())),
        }
        let dir = open::open_no_follow(canonical).map_err(|error| match error {
            OpenError::Link => replaced(),
            OpenError::Unavailable(why) => FilesError::Unavailable(why),
            OpenError::Io(error) if error.kind() == io::ErrorKind::NotFound => replaced(),
            OpenError::Io(error) => FilesError::Open(error.to_string()),
        })?;
        // A different folder at the same canonical path with no link in it (a remount whose
        // ids are not stable, a folder deleted and made again) is the same root: its identity
        // is recorded again. Anything else was refused above.
        let found = open::identity(&dir).map_err(|error| FilesError::Open(error.to_string()))?;
        let rerecorded = found != *identity;
        if rerecorded {
            *identity = found;
        }
        drop(state);
        let dir = Arc::new(dir);
        {
            // Checked again under the handles' lock: a close or a pause that began while this
            // open ran has already swept the handles, so nothing may be added after it.
            let mut handles = locked(&self.handles);
            if files.closed.load(Ordering::SeqCst) {
                return Err(FilesError::Archived(files.id.clone()));
            }
            if files.paused.load(Ordering::SeqCst) {
                return Err(FilesError::Moving);
            }
            handles.insert(key, Arc::clone(&dir));
        }
        Ok((dir, rerecorded))
    }

    /// Runs `work` on root `index` of the session while no close can start; says whether a
    /// root's identity was recorded again (the session record then needs writing).
    fn with_root<T>(
        &self,
        files: &SessionFiles,
        index: u32,
        work: impl FnOnce(&Dir) -> Result<T, FilesError>,
    ) -> Result<(T, bool), FilesError> {
        let _running = files.running.read().unwrap_or_else(PoisonError::into_inner);
        if files.closed.load(Ordering::SeqCst) {
            return Err(FilesError::Archived(files.id.clone()));
        }
        if files.remote {
            return Err(FilesError::Remote);
        }
        let (dir, rerecorded) = self.dir(files, index)?;
        let value = work(&dir)?;
        Ok((value, rerecorded))
    }
}

/// Canonicalises a root and records its identity, or says why it could not be.
fn identify(path: &Path) -> RootState {
    let unrecorded = |why: String| RootState::Unrecorded(why);
    let canonical = match std::fs::canonicalize(path) {
        Ok(canonical) => canonical,
        Err(error) => return unrecorded(error.to_string()),
    };
    if canonical.to_str().is_none() {
        return unrecorded("its path is not valid text".to_owned());
    }
    match open::open_no_follow(&canonical).map(|dir| open::identity(&dir)) {
        Ok(Ok(identity)) => RootState::Recorded {
            canonical,
            identity,
        },
        Ok(Err(error)) | Err(OpenError::Io(error)) => unrecorded(error.to_string()),
        Err(OpenError::Link) => unrecorded("a link is in its path".to_owned()),
        Err(OpenError::Unavailable(why)) => unrecorded(why),
    }
}

/// A short name for a root: its folder's name, numbered when two share one.
fn label(folder: &str, kind: FileRootKind, taken: &[Root]) -> String {
    let base = match kind {
        FileRootKind::Scratch => "Scratch".to_owned(),
        _ => Path::new(folder).file_name().map_or_else(
            || folder.to_owned(),
            |name| name.to_string_lossy().into_owned(),
        ),
    };
    let mut label = base.clone();
    let mut number = 1;
    while taken.iter().any(|root| root.label == label) {
        number += 1;
        label = format!("{base} ({number})");
    }
    label
}

impl DaemonState {
    /// The daemon's file roots and open directory handles.
    pub fn files(&self) -> &FileService {
        &self.files
    }

    /// Closes a session's file handles; before anything of the session is removed.
    pub(crate) fn end_session_files(&self, session_id: &str) {
        self.files.end_session(session_id);
    }

    /// `files.roots`: the folders the session's file pane may show.
    pub fn files_roots(&self, session_id: &str) -> Result<Vec<FileRoot>, FilesError> {
        let files = self.session_files(session_id)?;
        if files.remote {
            return Err(FilesError::Remote);
        }
        Ok(files
            .roots
            .iter()
            .enumerate()
            .map(|(index, root)| FileRoot {
                index: u32::try_from(index).unwrap_or(u32::MAX),
                label: root.label.clone(),
                path: root.folder.clone(),
                kind: root.kind,
            })
            .collect())
    }

    /// `files.read`: one read of a file below one of the session's roots.
    pub async fn files_read(&self, params: FilesReadParams) -> Result<FileContent, FilesError> {
        let files = self.session_files(&params.session_id)?;
        // Spelling first: a refused path never reaches the file system.
        names::components(&params.path)?;
        let service = Arc::clone(&self.files);
        let work = {
            let files = Arc::clone(&files);
            move || {
                let names = names::components(&params.path)?;
                let (offset, length) = (
                    params.offset.unwrap_or(0),
                    params.length.unwrap_or(MAX_TEXT),
                );
                service.with_root(&files, params.root, |dir| {
                    read::read(dir, &names, offset, length)
                })
            }
        };
        let (content, rerecorded) = tokio::task::spawn_blocking(work)
            .await
            .map_err(|error| FilesError::Join(error.to_string()))??;
        if rerecorded {
            self.record_root_ids(&files.id, &files.records());
        }
        Ok(content)
    }

    /// `files.list`: the entries of one folder below one of the session's roots.
    pub async fn files_list(&self, params: FilesListParams) -> Result<FilesListResult, FilesError> {
        let files = self.session_files(&params.session_id)?;
        let path = params.path.unwrap_or_default();
        let show_ignored = params.show_ignored;
        names::components(&path)?;
        let service = Arc::clone(&self.files);
        let work = {
            let files = Arc::clone(&files);
            move || {
                let names = names::components(&path)?;
                service.with_root(&files, params.root, |dir| {
                    let root = files
                        .canonicals()
                        .into_iter()
                        .nth(params.root as usize)
                        .flatten();
                    list::list(dir, root.as_deref(), &names, show_ignored)
                })
            }
        };
        let (listed, rerecorded) = tokio::task::spawn_blocking(work)
            .await
            .map_err(|error| FilesError::Join(error.to_string()))??;
        if rerecorded {
            self.record_root_ids(&files.id, &files.records());
        }
        Ok(listed)
    }

    /// `files.locate`: the `{root, path}` of an absolute path, or one relative to the working
    /// folder, when it lies inside one of the session's roots.
    pub async fn files_locate(
        &self,
        params: FilesLocateParams,
    ) -> Result<FilesLocateResult, FilesError> {
        let files = self.session_files(&params.session_id)?;
        let service = Arc::clone(&self.files);
        let work = {
            let files = Arc::clone(&files);
            move || locate::locate(&service, &files, &params.path)
        };
        let (located, rerecorded) = tokio::task::spawn_blocking(work)
            .await
            .map_err(|error| FilesError::Join(error.to_string()))??;
        if rerecorded {
            self.record_root_ids(&files.id, &files.records());
        }
        Ok(located)
    }

    fn session_files(&self, session_id: &str) -> Result<Arc<SessionFiles>, FilesError> {
        match self.files.session(session_id) {
            Some(files) => Ok(files),
            None if self.is_archived(session_id) => {
                Err(FilesError::Archived(session_id.to_owned()))
            }
            None => Err(FilesError::NoSession(session_id.to_owned())),
        }
    }
}

/// Hooks for tests; only the `testing` feature has them.
#[cfg(feature = "testing")]
pub mod testing {
    /// Makes every Linux root open on the calling thread answer as a host without `openat2`
    /// would (and stop doing so). It is per thread, so a test sets it and opens on its own thread.
    pub fn refuse_openat2(refused: bool) {
        super::open::testing::set(refused);
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    /// A host whose `openat2` is refused (an old kernel, a container's seccomp filter) shows no
    /// files: the open fails closed with a clear error and never falls back to one that follows
    /// links.
    #[test]
    fn a_host_without_openat2_gets_no_files() {
        let dir = tempfile::tempdir().unwrap();
        let service = FileService::default();
        let records = service.register(
            "s",
            false,
            vec![RootSpec {
                path: dir.path().to_path_buf(),
                kind: FileRootKind::Folder,
            }],
            &[],
        );
        assert_eq!(records.len(), 1);
        let files = service.session("s").unwrap();
        testing::refuse_openat2(true);
        let refused = service.with_root(&files, 0, |_| Ok(()));
        testing::refuse_openat2(false);
        let error = refused.unwrap_err();
        assert!(matches!(error, FilesError::Unavailable(_)), "{error}");
        assert!(error.to_string().contains("openat2"));
        assert_eq!(service.open_handles(), 0);
        service.with_root(&files, 0, |_| Ok(())).unwrap();
    }
}
