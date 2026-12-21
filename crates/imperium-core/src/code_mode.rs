//! The daemon's part of code mode's confinement.
//!
//! On Windows the worker runs at Low integrity, so everything Imperium keeps must carry a Medium
//! `NO_READ_UP` label a Low process cannot read past. The label is inherited, so files and
//! environments made later are covered too. Until the folders are labelled, or when a file cannot
//! take the label, code mode is unavailable and the reason names the file
//! (`imperium_script::windows::labels::status`). Elsewhere the worker confines itself and there
//! is nothing to do here.
//!
//! Labelling rewrites the security descriptor of everything in the daemon's folders the first
//! time, so it happens only for code mode: [`enable`] when code mode is on at start or is turned
//! on, and [`follow_move`] after the working folders move, only once code mode was enabled in this
//! daemon. A daemon that never uses code mode never labels anything: [`runner`] calls [`enable`]
//! the first time a session is made with `harness.code_mode` on.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

use imperium_config::Paths;

/// The folders a Low-integrity worker must not read: the data folder, the config folder, and the
/// environments' working folders when `workspaces.root` puts them outside both.
#[must_use]
pub fn label_targets(paths: &Paths, workspaces_root: &Path) -> Vec<PathBuf> {
    let mut targets: Vec<PathBuf> = Vec::new();
    for folder in [paths.data_dir(), paths.config_dir(), workspaces_root] {
        if !targets.iter().any(|target| folder.starts_with(target)) {
            targets.retain(|target| !target.starts_with(folder));
            targets.push(folder.to_path_buf());
        }
    }
    targets
}

/// The daemon's one launcher of `run_script` programs, built the first time a session needs it:
/// its worker slots (`harness.script_workers`) are shared by every session. `None` inside means
/// the worker is not installed, and code mode is unavailable.
///
/// It is set once per daemon process: the worker count and whether the worker was found are
/// fixed by the first session made with code mode on, and stay so until the daemon restarts.
/// A later change to `harness.script_workers`, or a worker installed after that first session,
/// takes effect only after a restart. Turning `harness.code_mode` off still takes effect for every
/// session made after it ([`runner`] checks the mode before it reads the cell).
static RUNNER: OnceLock<Option<Arc<imperium_script::Launcher>>> = OnceLock::new();

/// The runner a session of a daemon with `harness` settings is given: `None` when code mode is
/// `off`, or when the worker binary is not installed beside the daemon (the reason is logged,
/// once). The first call that finds code mode on [`enable`]s it, so the daemon's folders carry
/// their label (Windows) before a program runs. `IMPERIUM_SCRIPT_WORKER` names the worker
/// binary instead of the one beside the daemon (tests).
#[must_use]
pub fn runner(
    paths: &Paths,
    workspaces_root: &Path,
    harness: &imperium_config::HarnessSettings,
) -> Option<Arc<dyn imperium_script::ScriptRunner>> {
    if harness.code_mode == imperium_config::HarnessMode::Off {
        return None;
    }
    let launcher = RUNNER
        .get_or_init(|| {
            let worker = std::env::var_os("IMPERIUM_SCRIPT_WORKER")
                .map(PathBuf::from)
                .filter(|worker| worker.is_file())
                .or_else(|| {
                    std::env::current_exe()
                        .ok()
                        .and_then(|exe| imperium_script::worker_beside(&exe))
                });
            let Some(worker) = worker else {
                tracing::warn!(
                    "code mode is unavailable: the worker (imperium-script) is not installed \
                     beside the daemon"
                );
                return None;
            };
            enable(paths, workspaces_root);
            let workers = (harness.script_workers as usize).max(1);
            Some(Arc::new(imperium_script::Launcher::new(worker, workers)))
        })
        .clone()?;
    Some(launcher)
}

/// Whether code mode was enabled in this daemon, so its labels must follow the working folders.
static ENABLED: AtomicBool = AtomicBool::new(false);

/// Code mode is on at start, or is being turned on: labels the folders of [`label_targets`] in the
/// background (Windows), and from now on [`follow_move`] labels the working folders' new place.
pub fn enable(paths: &Paths, workspaces_root: &Path) {
    ENABLED.store(true, Ordering::SeqCst);
    label_folders(paths, workspaces_root, Labelling::start());
}

/// Whether [`enable`] was called in this daemon.
#[must_use]
pub fn enabled() -> bool {
    ENABLED.load(Ordering::SeqCst)
}

/// Labelling marked as under way (Windows: `labels::status` refuses workers until it is dropped).
/// A move of the working folders takes one with [`move_starting`] before it copies anything, and
/// hands it to [`follow_move`], so no worker starts from the start of the copy until the new
/// place is labelled; a move that fails drops it.
#[derive(Debug)]
pub struct Labelling {
    #[cfg(windows)]
    _pending: imperium_script::windows::labels::Pending,
}

impl Labelling {
    fn start() -> Self {
        Self {
            #[cfg(windows)]
            _pending: imperium_script::windows::labels::begin(),
        }
    }
}

/// A move of the working folders is starting: no worker starts until the [`Labelling`] returned
/// is dropped, by [`follow_move`] once the new place is labelled or by a move that fails.
#[must_use]
pub fn move_starting() -> Labelling {
    Labelling::start()
}

/// The working folders moved to `workspaces_root`: their labels follow when code mode is enabled;
/// otherwise nothing is labelled. `labelling` (from [`move_starting`]) is held until they are.
pub fn follow_move(paths: &Paths, workspaces_root: &Path, labelling: Labelling) {
    if enabled() {
        label_folders(paths, workspaces_root, labelling);
    }
}

/// Labels the folders of [`label_targets`] in the background (Windows), holding `labelling` until
/// done; does nothing elsewhere.
fn label_folders(paths: &Paths, workspaces_root: &Path, labelling: Labelling) {
    #[cfg(windows)]
    {
        let targets = label_targets(paths, workspaces_root);
        // Taken before the thread starts (by the caller), so no worker starts while the folders
        // are being labelled.
        let pending = labelling;
        let spawned = std::thread::Builder::new()
            .name("code-mode-labels".to_owned())
            .spawn(move || {
                match imperium_script::windows::labels::apply(&targets) {
                    Ok(done) => {
                        tracing::debug!(?done, "code mode: the daemon's folders are labelled")
                    }
                    Err(reason) => tracing::warn!(%reason, "code mode is unavailable"),
                }
                drop(pending);
            });
        if let Err(error) = spawned {
            tracing::warn!(%error, "code mode: could not start labelling the daemon's folders");
        }
    }
    #[cfg(not(windows))]
    let _ = (paths, workspaces_root, labelling);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn with_code_mode_off_no_runner_is_made() {
        let paths = Paths::under(Path::new("/home/user/.imperium"));
        let harness = imperium_config::HarnessSettings::default();
        assert_eq!(harness.code_mode, imperium_config::HarnessMode::Off);
        assert!(runner(&paths, Path::new("/work"), &harness).is_none());
    }

    #[test]
    fn the_data_and_config_folders_are_labelled_and_working_folders_only_when_elsewhere() {
        let paths = Paths::under(Path::new("/home/user/.imperium"));
        let inside = paths.data_dir().join("workspaces");
        assert_eq!(
            label_targets(&paths, &inside),
            vec![
                paths.data_dir().to_path_buf(),
                paths.config_dir().to_path_buf()
            ]
        );
        let elsewhere = Path::new("/work/imperium");
        assert_eq!(
            label_targets(&paths, elsewhere),
            vec![
                paths.data_dir().to_path_buf(),
                paths.config_dir().to_path_buf(),
                elsewhere.to_path_buf()
            ]
        );
        // A root that holds the others replaces them.
        let home = Path::new("/home/user/.imperium");
        assert_eq!(label_targets(&paths, home), vec![home.to_path_buf()]);
    }

    #[test]
    fn nothing_is_labelled_until_code_mode_is_enabled() {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::under(root.path());
        // A start and a move of the working folders with code mode never enabled.
        follow_move(&paths, &root.path().join("elsewhere"), move_starting());
        assert!(!enabled());
        #[cfg(windows)]
        assert!(imperium_script::windows::labels::status().is_err());
    }
}
