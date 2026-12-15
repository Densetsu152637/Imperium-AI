//! Creating a session's worktrees, within the layout's limits.

use super::*;

/// Adds `.worktrees/` to the repository's `info/exclude` unless it is there.
pub(super) fn exclude_worktrees(repo: &Path) -> Result<(), String> {
    let common = git(repo, &["rev-parse", "--git-common-dir"])?;
    let common = if Path::new(&common).is_absolute() {
        PathBuf::from(common)
    } else {
        repo.join(common)
    };
    let info = common.join("info");
    std::fs::create_dir_all(&info).map_err(|error| error.to_string())?;
    let exclude = info.join("exclude");
    let text = std::fs::read_to_string(&exclude).unwrap_or_default();
    if text.lines().any(|line| line.trim() == ".worktrees/") {
        return Ok(());
    }
    let mut next = text;
    if !next.is_empty() && !next.ends_with('\n') {
        next.push('\n');
    }
    next.push_str(".worktrees/\n");
    std::fs::write(&exclude, next).map_err(|error| error.to_string())
}

/// Starts `folders` on worktrees on `branch`: each folder in a git repository gets a new
/// worktree (one per repository, shared by folders in the same one) and is replaced by the same
/// place inside it. Returns the folders to use and, for each replaced folder, its worktree. On
/// failure, worktrees already made are removed again.
pub(crate) fn create(
    folders: &[String],
    branch: &str,
    layout: &Layout,
) -> Result<(Vec<String>, Vec<SessionWorktree>), String> {
    // Each repository's worktree root and start commit, once made.
    let mut roots: Vec<(PathBuf, String, Option<String>)> = Vec::new();
    let mut records = Vec::new();
    let mut used = Vec::new();
    for folder in folders {
        let Some(repo) = repository(Path::new(folder)) else {
            used.push(folder.clone());
            continue;
        };
        let inside = Path::new(folder)
            .canonicalize()
            .ok()
            .and_then(|canonical| {
                PathBuf::from(plain(&canonical))
                    .strip_prefix(&repo)
                    .ok()
                    .map(Path::to_path_buf)
            })
            .unwrap_or_default();
        let (root, base) = match roots.iter().find(|(known, _, _)| *known == repo) {
            Some((_, root, base)) => (root.clone(), base.clone()),
            None => match make(&repo, branch, layout) {
                Ok((root, base)) => {
                    roots.push((repo.clone(), root.clone(), base.clone()));
                    (root, base)
                }
                Err(error) => {
                    for (repo, root, _) in &roots {
                        let _ = git(repo, &["worktree", "remove", "--force", root]);
                    }
                    return Err(format!("{folder}: {error}"));
                }
            },
        };
        let path = if inside.as_os_str().is_empty() {
            root
        } else {
            plain(&Path::new(&root).join(&inside))
        };
        used.push(path.clone());
        records.push(SessionWorktree {
            folder: folder.clone(),
            path,
            branch: branch.to_string(),
            repo: plain(&repo),
            base,
        });
    }
    Ok((used, records))
}

/// Whether `repo` is itself a linked worktree (its git folder is not the common one).
pub(super) fn is_linked_worktree(repo: &Path) -> bool {
    let (Ok(dir), Ok(common)) = (
        git(repo, &["rev-parse", "--absolute-git-dir"]),
        git(
            repo,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        ),
    ) else {
        return false;
    };
    match (
        Path::new(&dir).canonicalize(),
        Path::new(&common).canonicalize(),
    ) {
        (Ok(dir), Ok(common)) => dir != common,
        _ => dir != common,
    }
}

/// The commit a new worktree starts from, per `worktrees.base`: `None` is the repository's
/// current `HEAD`. A repository that is itself a linked worktree (a delegator's own) always
/// gives `None`, so a writer starts from where its delegator is.
pub(super) fn start_point(repo: &Path, base: &str) -> Result<Option<String>, String> {
    if base == "head" || base.is_empty() || is_linked_worktree(repo) {
        return Ok(None);
    }
    if base == "default" {
        // The remote's default branch, else HEAD.
        let Ok(reference) = git(repo, &["symbolic-ref", "-q", "refs/remotes/origin/HEAD"]) else {
            return Ok(None);
        };
        return Ok(git(
            repo,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{reference}^{{commit}}"),
            ],
        )
        .ok());
    }
    git(
        repo,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{base}^{{commit}}"),
        ],
    )
    .map(Some)
    .map_err(|_| format!("worktrees.base {base:?} is not a commit of this repository"))
}

/// The folders the daemon makes worktrees of `repo` in, wherever `[worktrees]` has pointed
/// them: each place, not only the current one, so a changed `location` still counts what it
/// made before.
pub(super) fn made_roots(repo: &Path, layout: &Layout) -> Vec<PathBuf> {
    let name = repo
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "repo".into());
    let mut roots = vec![repo.join(".worktrees")];
    if let Some(parent) = repo.parent() {
        roots.push(parent.join(format!("{name}.worktrees")));
    }
    if let Some(data) = &layout.data_dir {
        roots.push(data_folder(data, repo, &name));
    }
    match &layout.place {
        Place::Under(dir) => roots.push(dir.join(&name)),
        Place::Custom(template) => roots.extend(custom_root(template)),
        Place::InRepo | Place::Data(_) | Place::Sibling => {}
    }
    roots
}

/// The linked worktrees of `repo` the daemon made, as folders: those in a folder it makes them
/// in ([`made_roots`]) or that a session or writer records ([`Layout::recorded`]). A worktree
/// the user made, on whatever branch, is not counted, and one the daemon made is whatever its
/// branch is called.
pub(super) fn made_worktrees(repo: &Path, layout: &Layout) -> Vec<PathBuf> {
    let Ok(listed) = git(repo, &["worktree", "list", "--porcelain"]) else {
        return Vec::new();
    };
    let roots: Vec<String> = made_roots(repo, layout)
        .iter()
        .map(|root| normalised(root))
        .collect();
    let recorded: Vec<String> = layout
        .recorded
        .iter()
        .map(|path| normalised(Path::new(path)))
        .collect();
    listed
        .lines()
        .filter_map(|line| line.strip_prefix("worktree "))
        // The first is the main checkout.
        .skip(1)
        .filter(|folder| {
            let here = normalised(Path::new(folder));
            roots.iter().any(|root| within(&here, root))
                || recorded.iter().any(|path| within(path, &here))
        })
        .map(PathBuf::from)
        .collect()
}

/// Refuses a new worktree of `repo` above the layout's limits.
pub(super) fn check_limits(repo: &Path, layout: &Layout) -> Result<(), String> {
    let made = made_worktrees(repo, layout);
    if made.len() >= layout.max_worktrees as usize {
        return Err(format!(
            "{} already has {} worktrees made by Imperium (worktrees.max_worktrees = {}); remove \
             some or raise the limit",
            repo.display(),
            made.len(),
            layout.max_worktrees
        ));
    }
    if !made.is_empty() {
        let used: u64 = made.iter().map(|tree| tree_bytes(tree)).sum();
        if used >= layout.max_disk_bytes {
            return Err(format!(
                "the worktrees of {} take {} MiB (worktrees.max_disk_gb = {} GB); remove some or \
                 raise the limit",
                repo.display(),
                used >> 20,
                layout.max_disk_bytes >> 30
            ));
        }
    }
    Ok(())
}

/// Makes the worktree for `repo`, returning its folder and the commit it started from.
pub(super) fn make(
    repo: &Path,
    branch: &str,
    layout: &Layout,
) -> Result<(String, Option<String>), String> {
    check_limits(repo, layout)?;
    let path = layout.target(repo, branch)?;
    // A custom folder inside the repository would show in its status (it is not excluded).
    if matches!(layout.place, Place::Custom(_)) && within(&normalised(&path), &normalised(repo)) {
        return Err(format!(
            "worktrees.custom_path puts the worktree at {} inside the repository {}; choose a \
             folder outside it",
            path.display(),
            repo.display()
        ));
    }
    // Everything that can refuse comes before anything is written.
    check_filters(repo)?;
    let start = start_point(repo, &layout.base)?;
    if layout.place == Place::InRepo {
        exclude_worktrees(repo)?;
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let shown = plain(&path);
    // Nothing is checked out by `worktree add` itself: the git it starts for the checkout reads
    // the config under the new worktree's own folder and branch (`includeIf "gitdir:"` and
    // `"onbranch:"`), which the check and the driver listing here, in `repo`, do not see.
    let mut add = vec![
        "worktree",
        "add",
        "--no-checkout",
        "-b",
        branch,
        "--",
        &shown,
    ];
    if let Some(start) = &start {
        add.push(start);
    }
    git(repo, &add)?;
    forget_figure(&path);
    if let Err(error) = check_out(Path::new(&shown)) {
        // The branch is kept, as removing a session's worktrees keeps it.
        let _ = git(repo, &["worktree", "remove", "--force", "--", &shown]);
        return Err(error);
    }
    let base = git(Path::new(&shown), &["rev-parse", "HEAD"]).ok();
    Ok((shown, base))
}

/// Checks out the new worktree `tree`'s branch, after checking its config as git sees it there
/// ([`check_filters`]), with the drivers it names neutralised there ([`crate::safe_git::command`]).
pub(super) fn check_out(tree: &Path) -> Result<(), String> {
    check_filters(tree)?;
    git(tree, &["reset", "-q", "--hard", "HEAD"]).map(|_| ())
}

/// The folders a resumed session uses: each folder recorded with a worktree is replaced by it.
pub(crate) fn apply(folders: &[String], worktrees: &[SessionWorktree]) -> Vec<String> {
    folders
        .iter()
        .map(|folder| {
            worktrees
                .iter()
                .find(|tree| tree.folder == *folder)
                .map_or_else(|| folder.clone(), |tree| tree.path.clone())
        })
        .collect()
}
