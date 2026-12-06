//! Sessions started on git worktrees: each environment folder inside a git repository is
//! replaced by a new worktree of that repository on a new branch, so the session's changes stay
//! apart from the checkout the user works in. Folders outside a repository are used as they are.
//!
//! Where they go is a [`Layout`] built from `[worktrees]` (`location`, `base` and the limits)
//! and an environment's own worktree folder: `<folder>/<repo name>/<branch>` for the latter,
//! and otherwise inside the repository in `.worktrees/<branch>` (added to the repository's
//! `.git/info/exclude` so it is never committed), under the data folder, beside the
//! repository, or at a custom path. Removing one keeps its branch.

use std::path::{Path, PathBuf};

use imperium_config::{Settings, WorktreeLocation};
use imperium_protocol::methods::SessionWorktree;
use sha2::{Digest, Sha256};

/// Where a repository's worktrees go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    /// `<repo>/.worktrees/<branch>`, excluded from git.
    InRepo,
    /// `<dir>/<repo name>/<branch>`: an environment's own folder.
    Under(PathBuf),
    /// `<data>/worktrees/<repo name>-<8 hex of the repository path's hash>/<branch>`.
    Data(PathBuf),
    /// `<repo>/../<repo name>.worktrees/<branch>`.
    Sibling,
    /// An absolute template with `{repo}`, `{branch}`, `{session}` and `{task}`.
    Custom(String),
}

/// How worktrees are made: where, from what, and how many.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    pub place: Place,
    /// `worktrees.base`: `head`, `default` or a ref name.
    pub base: String,
    /// The branch prefix, which also marks the worktrees the daemon made when counting them.
    pub prefix: String,
    pub max_worktrees: u32,
    pub max_disk_bytes: u64,
    /// The session and writer task a worktree is for, for a custom path's `{session}`/`{task}`.
    pub session: String,
    pub task: String,
}

impl Layout {
    /// Today's behaviour with the given folder (an environment's or `sessions.worktree_dir`):
    /// from `HEAD`, no more limits than the defaults.
    pub fn legacy(dir: Option<&Path>) -> Layout {
        Layout {
            place: dir.map_or(Place::InRepo, |dir| Place::Under(dir.to_path_buf())),
            base: "head".into(),
            prefix: "imperium/".into(),
            max_worktrees: 20,
            max_disk_bytes: 50 << 30,
            session: String::new(),
            task: String::new(),
        }
    }

    /// The layout `settings` describe. `env_dir` is the environment's own worktree folder, which
    /// wins over `[worktrees]`; `data_dir` is the daemon's data folder.
    pub fn from_settings(
        settings: &Settings,
        env_dir: Option<PathBuf>,
        data_dir: &Path,
        session: &str,
    ) -> Layout {
        let tree = &settings.worktrees;
        let place = match env_dir {
            Some(dir) => Place::Under(dir),
            None => {
                let effective = tree.effective_location(&settings.sessions);
                match effective.location {
                    WorktreeLocation::InRepo => Place::InRepo,
                    WorktreeLocation::Data => Place::Data(data_dir.to_path_buf()),
                    WorktreeLocation::Sibling => Place::Sibling,
                    WorktreeLocation::Custom => Place::Custom(effective.custom_path),
                }
            }
        };
        Layout {
            place,
            base: tree.base.clone(),
            prefix: tree.branch_prefix.clone(),
            max_worktrees: tree.max_worktrees,
            max_disk_bytes: u64::from(tree.max_disk_gb) << 30,
            session: session.to_string(),
            task: String::new(),
        }
    }

    /// The same layout for a writer's task.
    pub fn for_task(&self, task: &str) -> Layout {
        Layout {
            task: task.to_string(),
            ..self.clone()
        }
    }

    /// The folder for `branch`'s worktree of `repo`. Does not make it.
    fn target(&self, repo: &Path, branch: &str) -> Result<PathBuf, String> {
        let name = repo
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "repo".into());
        let folder = folder_name(branch);
        match &self.place {
            Place::InRepo => Ok(repo.join(".worktrees").join(folder)),
            Place::Under(dir) => Ok(dir.join(&name).join(folder)),
            Place::Data(data) => {
                let digest = Sha256::digest(plain(repo).as_bytes());
                let hash: String = digest
                    .iter()
                    .take(4)
                    .map(|byte| format!("{byte:02x}"))
                    .collect();
                Ok(data
                    .join("worktrees")
                    .join(format!("{name}-{hash}"))
                    .join(folder))
            }
            Place::Sibling => {
                let parent = repo
                    .parent()
                    .ok_or_else(|| format!("{} has no parent folder", repo.display()))?;
                Ok(parent.join(format!("{name}.worktrees")).join(folder))
            }
            Place::Custom(template) => {
                let path = template
                    .replace("{repo}", &name)
                    .replace("{branch}", &folder)
                    .replace("{session}", &folder_name(&self.session))
                    .replace("{task}", &folder_name(&self.task));
                if path.contains('{') || path.contains('}') {
                    return Err(format!(
                        "worktrees.custom_path {template:?} has a placeholder other than \
                         {{repo}}, {{branch}}, {{session}} and {{task}}"
                    ));
                }
                Ok(PathBuf::from(path))
            }
        }
    }
}

/// Runs git in `dir` with nothing from the repository's config able to run (hooks and
/// fsmonitor off, no network; [`crate::safe_git`]), returning its trimmed output or its error
/// message.
pub(crate) fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    crate::safe_git::run(crate::safe_git::command(dir).args(args))
        .map(|out| crate::safe_git::text(&out))
}

/// Refuses a repository whose own config names programs a checkout would run (filter drivers;
/// the review's commit list): `worktree add` checks files out in the daemon.
fn check_filters(repo: &Path) -> Result<(), String> {
    crate::review::check_repository_config(repo, crate::review::Step::Checkout, "add the worktree")
}

/// The top folder of the repository `folder` is in, if it is in one.
pub(crate) fn repository(folder: &Path) -> Option<PathBuf> {
    let top = git(folder, &["rev-parse", "--show-toplevel"]).ok()?;
    // git prints forward slashes on Windows; compare canonical paths (written plainly, since
    // git does not take Windows' `\\?\` paths).
    let top = PathBuf::from(top).canonicalize().ok()?;
    Some(PathBuf::from(plain(&top)))
}

/// Whether `folder` looks like it is inside a git repository: it or a parent holds `.git`. A
/// cheap check for listings; starting worktrees asks git itself.
pub(crate) fn in_repository(folder: &Path) -> bool {
    folder.ancestors().any(|dir| dir.join(".git").exists())
}

/// The branch name as a single folder name.
fn folder_name(branch: &str) -> String {
    branch
        .chars()
        .map(|c| if c == '/' || c == '\\' { '-' } else { c })
        .collect()
}

/// A path as people write it: without Windows' `\\?\` prefix.
fn plain(path: &Path) -> String {
    let shown = path.display().to_string();
    match shown.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => rest.to_string(),
        _ => shown,
    }
}

/// Adds `.worktrees/` to the repository's `info/exclude` unless it is there.
fn exclude_worktrees(repo: &Path) -> Result<(), String> {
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
fn is_linked_worktree(repo: &Path) -> bool {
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
fn start_point(repo: &Path, base: &str) -> Result<Option<String>, String> {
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

/// Most entries a size walk visits.
const WALK_LIMIT: usize = 200_000;

/// Bytes under `root`, not following links, stopping after `limit` entries; whether it stopped
/// there (so the total is a lower bound).
fn walk_size(root: &Path, limit: usize) -> (u64, bool) {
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

/// Bytes under `root`, not following links, stopping after `limit` entries.
fn walk_bytes(root: &Path, limit: usize) -> u64 {
    walk_size(root, limit).0
}

/// How long a measured size is kept.
const SIZE_KEPT: std::time::Duration = std::time::Duration::from_secs(60);

type Sizes = std::collections::HashMap<String, (std::time::Instant, u64, bool)>;

/// The disk the worktree at `tree` takes and whether the walk was cut short, kept for a minute
/// so a list that is asked for again does not walk every worktree again. Blocking: callers run
/// it off the RPC thread.
pub(crate) fn disk_use(tree: &Path) -> (u64, bool) {
    static SIZES: std::sync::OnceLock<std::sync::Mutex<Sizes>> = std::sync::OnceLock::new();
    let sizes = SIZES.get_or_init(Default::default);
    let key = key(tree);
    {
        let known = sizes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((at, bytes, capped)) = known.get(&key)
            && at.elapsed() < SIZE_KEPT
        {
            return (*bytes, *capped);
        }
    }
    let (bytes, capped) = walk_size(tree, WALK_LIMIT);
    sizes
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(key, (std::time::Instant::now(), bytes, capped));
    (bytes, capped)
}

/// A folder as one spelling for comparing: canonical when it exists, else as written.
pub(crate) fn key(path: &Path) -> String {
    path.canonicalize().map_or_else(
        |_| path.display().to_string(),
        |canonical| plain(&canonical),
    )
}

/// The linked worktrees of `repo` the daemon made: those on a branch that starts with the
/// layout's prefix (every linked one when the prefix is empty), as folders.
fn made_worktrees(repo: &Path, prefix: &str) -> Vec<PathBuf> {
    let Ok(listed) = git(repo, &["worktree", "list", "--porcelain"]) else {
        return Vec::new();
    };
    let wanted = format!("refs/heads/{prefix}");
    let mut found = Vec::new();
    // Blocks are separated by a blank line; the first is the main checkout.
    for block in listed.split("\n\n").skip(1) {
        let mut folder = None;
        let mut branch = "";
        for line in block.lines() {
            if let Some(path) = line.strip_prefix("worktree ") {
                folder = Some(PathBuf::from(path));
            } else if let Some(name) = line.strip_prefix("branch ") {
                branch = name;
            }
        }
        if let Some(folder) = folder
            && (prefix.is_empty() || branch.starts_with(&wanted))
        {
            found.push(folder);
        }
    }
    found
}

/// Refuses a new worktree of `repo` above the layout's limits.
fn check_limits(repo: &Path, layout: &Layout) -> Result<(), String> {
    let made = made_worktrees(repo, &layout.prefix);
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
        let used: u64 = made.iter().map(|tree| walk_bytes(tree, WALK_LIMIT)).sum();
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
fn make(repo: &Path, branch: &str, layout: &Layout) -> Result<(String, Option<String>), String> {
    check_limits(repo, layout)?;
    let path = layout.target(repo, branch)?;
    if layout.place == Place::InRepo {
        exclude_worktrees(repo)?;
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let shown = plain(&path);
    check_filters(repo)?;
    let start = start_point(repo, &layout.base)?;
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
fn check_out(tree: &Path) -> Result<(), String> {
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

/// Whether the worktree `record` holds work that removing it would lose: uncommitted changes, or
/// commits its start commit lacks (all of them, when the start commit was not recorded). A
/// worktree whose folder is gone holds nothing.
pub(crate) fn holds_work(record: &SessionWorktree) -> bool {
    let tree = Path::new(&record.path);
    if !tree.is_dir() {
        return false;
    }
    let dirty = crate::safe_git::run(&mut crate::safe_git::status(tree))
        .map_or(true, |status| !crate::safe_git::text(&status).is_empty());
    if dirty {
        return true;
    }
    match &record.base {
        Some(base) => git(tree, &["rev-list", "--count", &format!("{base}..HEAD")])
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
/// ([`holds_work`]). Branches are kept.
pub(crate) fn remove_unless_unmerged(records: &[SessionWorktree], keep_unmerged: bool) -> Cleaned {
    let mut cleaned = Cleaned::default();
    let mut doomed = Vec::new();
    for record in records {
        if keep_unmerged && holds_work(record) {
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
            Ok(_) => removed.push(root),
            Err(error) => failed.push(format!("{root}: {error}")),
        }
    }
    (removed, failed)
}

/// One worktree git lists for a repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Listed {
    /// The folder, as git spells it.
    pub(crate) path: String,
    /// The commit HEAD is at.
    pub(crate) head: Option<String>,
    /// The branch checked out (short name); `None` when detached.
    pub(crate) branch: Option<String>,
    /// Whether it is the repository's main checkout (git lists it first).
    pub(crate) main: bool,
}

/// The worktrees of the repository `repo` is in (its main checkout first), without those whose
/// folder is gone (prunable) and bare repositories.
pub(crate) fn listed(repo: &Path) -> Result<Vec<Listed>, String> {
    let text = git(repo, &["worktree", "list", "--porcelain"])?;
    let mut found = Vec::new();
    for (index, block) in text.split("\n\n").enumerate() {
        let mut path = None;
        let mut head = None;
        let mut branch = None;
        let mut skip = false;
        for line in block.lines() {
            let line = line.trim_end_matches('\r');
            if let Some(folder) = line.strip_prefix("worktree ") {
                path = Some(folder.to_string());
            } else if let Some(sha) = line.strip_prefix("HEAD ") {
                head = Some(sha.to_string()).filter(|sha| sha.chars().any(|c| c != '0'));
            } else if let Some(name) = line.strip_prefix("branch ") {
                branch = Some(name.strip_prefix("refs/heads/").unwrap_or(name).to_string());
            } else if line == "bare" || line.starts_with("prunable") {
                skip = true;
            }
        }
        if let Some(path) = path
            && !skip
        {
            found.push(Listed {
                path,
                head,
                branch,
                main: index == 0,
            });
        }
    }
    Ok(found)
}

/// Whether the worktree at `tree` has uncommitted changes or untracked files (a folder that
/// cannot be read counts as dirty).
pub(crate) fn is_dirty(tree: &Path) -> bool {
    if !tree.is_dir() {
        return false;
    }
    crate::safe_git::run(&mut crate::safe_git::status(tree))
        .map_or(true, |status| !crate::safe_git::text(&status).is_empty())
}

/// The commit a worktree's base line is at now, per `worktrees.base`: the remote's default
/// branch, a named ref, or the repository's own `HEAD`.
pub(crate) fn base_tip(repo: &Path, base: &str) -> Option<String> {
    match start_point(repo, base) {
        Ok(Some(commit)) => Some(commit),
        _ => git(repo, &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])
            .ok()
            .filter(|sha| !sha.is_empty()),
    }
}

/// How far the commit `head` is ahead of and behind `target`, counted in `repo` (commits `head`
/// has that `target` lacks, and the other way round).
pub(crate) fn divergence(repo: &Path, target: &str, head: &str) -> (u32, u32) {
    let counts = git(
        repo,
        &[
            "rev-list",
            "--left-right",
            "--count",
            &format!("{target}...{head}"),
        ],
    );
    let Ok(counts) = counts else {
        return (0, 0);
    };
    let mut numbers = counts
        .split_whitespace()
        .map(|n| n.parse::<u32>().unwrap_or(0));
    let behind = numbers.next().unwrap_or(0);
    let ahead = numbers.next().unwrap_or(0);
    (ahead, behind)
}

/// The best common ancestor of two commits.
pub(crate) fn merge_base(repo: &Path, one: &str, other: &str) -> Option<String> {
    git(repo, &["merge-base", one, other])
        .ok()
        .filter(|sha| !sha.is_empty())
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
    Ok(root)
}
