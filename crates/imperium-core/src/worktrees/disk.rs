//! Disk use of a worktree, walked with a limit and cached briefly.

use super::*;

/// Most entries one worktree's disk figure counts.
pub(super) const WALK_LIMIT: usize = 200_000;

/// How long a worktree's disk figure is reused before the folder is walked again.
pub(super) const FIGURE_LIFE: Duration = Duration::from_secs(300);

/// Bytes under `root`, not following links, and whether the walk stopped after `limit` entries
/// (so the figure is lower than the truth).
pub(super) fn walk_bytes(root: &Path, limit: usize) -> (u64, bool) {
    let mut total = 0;
    let mut seen = 0;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            if seen > limit {
                return (total, true);
            }
            // A directory entry's own type: a link is neither a directory nor a file here, so
            // it is never followed out of the worktree.
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                stack.push(entry.path());
            } else if kind.is_file()
                && let Ok(meta) = entry.metadata()
            {
                total += meta.len();
            }
        }
    }
    (total, false)
}

/// A disk figure: when it was measured, the bytes, and whether the walk stopped at its limit.
pub(super) type Figure = (Instant, u64, bool);

/// The disk figures measured so far, by normalised folder.
pub(super) fn figures() -> &'static Mutex<HashMap<String, Figure>> {
    static FIGURES: OnceLock<Mutex<HashMap<String, Figure>>> = OnceLock::new();
    FIGURES.get_or_init(Mutex::default)
}

/// Drops the disk figure kept for `tree`: a worktree was made or removed there, so what was
/// measured is not what is there.
pub(super) fn forget_figure(tree: &Path) {
    figures()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&normalised(tree));
}

/// The bytes the worktree `tree` takes, and whether the walk stopped at its limit (so the
/// figure is lower than the truth), reused for [`FIGURE_LIFE`] so a busy repository's worktrees
/// are not walked for every new one or every listing. A walk that stops at its limit is logged:
/// the figure, and so the disk limit, then undercounts. Blocking: callers run it off the RPC
/// thread.
pub(crate) fn disk_use(tree: &Path) -> (u64, bool) {
    let figures = figures();
    let key = normalised(tree);
    if let Some((at, bytes, truncated)) = figures
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&key)
        && at.elapsed() < FIGURE_LIFE
    {
        return (*bytes, *truncated);
    }
    let (bytes, truncated) = walk_bytes(tree, WALK_LIMIT);
    if truncated {
        tracing::warn!(
            worktree = %tree.display(),
            limit = WALK_LIMIT,
            "the disk walk of a worktree stopped at its entry limit: worktrees.max_disk_gb counts less than the worktree takes"
        );
    }
    figures
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(key, (Instant::now(), bytes, truncated));
    (bytes, truncated)
}

/// The bytes the worktree `tree` takes ([`disk_use`]).
pub(super) fn tree_bytes(tree: &Path) -> u64 {
    disk_use(tree).0
}
