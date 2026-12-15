//! Removing worktrees, and telling which hold work.

use super::*;

/// The linked worktree (from the repository's own list) that holds the recorded folder `path`.
/// Refused when a link stands at the recorded folder or between it and that worktree's top:
/// the folder would then lead into some other worktree.
pub(crate) fn registered_root(repo: &Path, path: &Path) -> Result<String, String> {
    let listed = git(repo, &["worktree", "list", "--porcelain"])?;
    let wanted = path
        .canonicalize()
        .map_err(|error| format!("the worktree is gone: {error}"))?;
    let (_, root, canonical_root) = listed
        .lines()
        .filter_map(|line| line.strip_prefix("worktree "))
        // The first is the main checkout, which is never removed.
        .skip(1)
        .filter_map(|tree| {
            let canonical = Path::new(tree).canonicalize().ok()?;
            wanted
                .starts_with(&canonical)
                .then(|| (canonical.components().count(), plain(&canonical), canonical))
        })
        .max()
        .ok_or_else(|| "not a linked worktree of its repository".to_string())?;
    let moved = "a link stands at the recorded worktree folder; remove the worktree by hand";
    // The recorded folder itself, as its parent sees it.
    let through_parent = match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => parent.canonicalize().ok().map(|p| p.join(name)),
        _ => None,
    };
    if through_parent.as_ref() != Some(&wanted) {
        return Err(moved.into());
    }
    // And each folder from the worktree's top down to it.
    let depth = wanted
        .strip_prefix(&canonical_root)
        .map_or(0, |inside| inside.components().count());
    if path.ancestors().take(depth + 1).any(|folder| {
        std::fs::symlink_metadata(folder).is_ok_and(|meta| meta.file_type().is_symlink())
    }) {
        return Err(moved.into());
    }
    Ok(root)
}

/// Whether git's own folder for the worktree `tree` is one of `repo`'s linked-worktree folders
/// (`<common dir>/worktrees/<name>`). A session can rewrite the `.git` file in its worktree to
/// point at another repository, whose status would then be read as the worktree's.
pub(super) fn belongs_to(tree: &Path, repo: &Path) -> bool {
    let (Ok(dir), Ok(common)) = (
        git(tree, &["rev-parse", "--absolute-git-dir"]),
        git(
            repo,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        ),
    ) else {
        return false;
    };
    let wanted = normalised(&Path::new(&common).join("worktrees"));
    Path::new(&dir)
        .parent()
        .is_some_and(|parent| normalised(parent) == wanted)
}

/// Whether a submodule of the worktree `tree` is checked out (its folder holds anything).
/// `git status` is told to ignore submodules, so what is changed inside one would not show.
pub(crate) fn has_populated_submodule(tree: &Path) -> bool {
    let Ok(listed) =
        crate::safe_git::run(crate::safe_git::command(tree).args(["ls-files", "--stage", "-z"]))
    else {
        // Unreadable: assume there is.
        return true;
    };
    String::from_utf8_lossy(&listed)
        .split('\0')
        // `<mode> <object> <stage>\t<path>`; a submodule is a `160000` entry.
        .filter_map(|entry| entry.strip_prefix("160000 "))
        .filter_map(|entry| entry.split_once('\t'))
        .any(|(_, path)| {
            std::fs::read_dir(tree.join(path)).is_ok_and(|mut folder| folder.next().is_some())
        })
}

/// Whether the worktree `record`, which is registered at `root` ([`registered_root`], checked by
/// the caller first), holds work that removing it would lose: uncommitted changes, a checked-out
/// submodule, or commits its start commit lacks (all of them, when the start commit was not
/// recorded). Files git ignores are not looked at, so they are not protected. A worktree git
/// cannot vouch for as one of the repository's own counts as holding work.
pub(crate) fn holds_work(record: &SessionWorktree, root: &Path) -> bool {
    if !root.is_dir() {
        return false;
    }
    if !belongs_to(root, Path::new(&record.repo)) {
        return true;
    }
    let dirty = crate::safe_git::run(&mut crate::safe_git::status(root))
        .map_or(true, |status| !crate::safe_git::text(&status).is_empty());
    if dirty || has_populated_submodule(root) {
        return true;
    }
    match &record.base {
        Some(base) => git(root, &["rev-list", "--count", &format!("{base}..HEAD")])
            .map_or(true, |count| count != "0"),
        None => true,
    }
}

/// What automatic cleanup did with a set of worktrees.
#[derive(Debug, Default)]
pub struct Cleaned {
    pub removed: Vec<String>,
    /// Worktrees kept because they hold work (`worktrees.keep_unmerged`), as `<folder>`.
    pub kept: Vec<String>,
    pub failed: Vec<String>,
}

/// Removes the worktrees `records` name, except, with `keep_unmerged`, those that hold work
/// ([`holds_work`]). Branches are kept. A record whose folder is not a linked worktree of its
/// repository is never asked about its work (git there would answer for whatever its `.git`
/// names): it is left to [`remove`], which reports it as failed.
pub(crate) fn remove_unless_unmerged(records: &[SessionWorktree], keep_unmerged: bool) -> Cleaned {
    let mut cleaned = Cleaned::default();
    let mut doomed = Vec::new();
    for record in records {
        let holds = keep_unmerged
            && registered_root(Path::new(&record.repo), Path::new(&record.path))
                .is_ok_and(|root| holds_work(record, Path::new(&root)));
        if holds {
            cleaned.kept.push(record.path.clone());
        } else {
            doomed.push(record.clone());
        }
    }
    let (removed, failed) = remove(&doomed);
    cleaned.removed = removed;
    cleaned.failed = failed;
    cleaned
}

/// Removes the worktrees `records` name (one per repository, whatever is in them), keeping
/// their branches. Returns the folders removed and the failures.
pub(crate) fn remove(records: &[SessionWorktree]) -> (Vec<String>, Vec<String>) {
    let mut removed: Vec<String> = Vec::new();
    let mut failed = Vec::new();
    for record in records {
        // The worktree is looked up in the repository's own list (never by asking git inside
        // the session's folder, whose `.git` the session could have rewritten): the linked
        // worktree that holds the recorded path.
        let root = match registered_root(Path::new(&record.repo), Path::new(&record.path)) {
            Ok(root) => root,
            Err(error) => {
                failed.push(format!("{}: {error}", record.path));
                continue;
            }
        };
        let same = |known: &String| {
            Path::new(known).canonicalize().ok() == Path::new(&root).canonicalize().ok()
        };
        if removed.iter().any(same) {
            continue;
        }
        match git(
            Path::new(&record.repo),
            &["worktree", "remove", "--force", "--", &root],
        ) {
            Ok(_) => {
                forget_figure(Path::new(&root));
                removed.push(root);
            }
            Err(error) => failed.push(format!("{root}: {error}")),
        }
    }
    (removed, failed)
}

/// Removes the linked worktree at `path` of `repo`: looked up in the repository's own list
/// ([`registered_root`]) and removed with `git worktree remove` (`--force` with `force`, which
/// takes uncommitted changes with it). Its branch stays. Returns the folder removed.
pub(crate) fn remove_one(repo: &Path, path: &Path, force: bool) -> Result<String, String> {
    let root = registered_root(repo, path)?;
    let mut args = vec!["worktree", "remove"];
    if force {
        args.push("--force");
    }
    args.push("--");
    args.push(&root);
    git(repo, &args)?;
    forget_figure(Path::new(&root));
    Ok(root)
}
