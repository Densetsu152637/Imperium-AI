//! Where worktrees go: the layout settings and path rules.

use super::*;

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
    /// What the branch of a session's or writer's worktree starts with.
    pub prefix: String,
    pub max_worktrees: u32,
    pub max_disk_bytes: u64,
    /// The daemon's data folder, whose `worktrees` folder holds the worktrees of `data`.
    pub data_dir: Option<PathBuf>,
    /// The worktree folders sessions are recorded as working in. With the folders the daemon
    /// makes them in, these are the worktrees counted against the limits.
    pub recorded: Vec<String>,
    /// The session and writer task a worktree is for, for a custom path's `{session}`/`{task}`.
    pub session: String,
    pub task: String,
}

impl Layout {
    /// The defaults with the given folder as `<folder>/<repo>/<branch>` (no folder: in the
    /// repository): from `HEAD`, no more limits than the defaults. Sessions use
    /// [`Self::from_settings`]; this is for a writer set made without settings.
    pub fn legacy(dir: Option<&Path>) -> Layout {
        Layout {
            place: dir.map_or(Place::InRepo, |dir| Place::Under(dir.to_path_buf())),
            base: "head".into(),
            prefix: "imperium/".into(),
            max_worktrees: 20,
            max_disk_bytes: 50 << 30,
            data_dir: None,
            recorded: Vec::new(),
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
            data_dir: Some(data_dir.to_path_buf()),
            recorded: Vec::new(),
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
    pub(super) fn target(&self, repo: &Path, branch: &str) -> Result<PathBuf, String> {
        let name = repo
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "repo".into());
        let folder = folder_name(branch);
        match &self.place {
            Place::InRepo => Ok(repo.join(".worktrees").join(folder)),
            Place::Under(dir) => Ok(dir.join(&name).join(folder)),
            Place::Data(data) => Ok(data_folder(data, repo, &name).join(folder)),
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

/// `<data>/worktrees/<repo name>-<8 hex of the repository path's hash>`: where the worktrees of
/// `repo` go with `location = "data"`.
pub(super) fn data_folder(data: &Path, repo: &Path, name: &str) -> PathBuf {
    let digest = Sha256::digest(plain(repo).as_bytes());
    let hash: String = digest
        .iter()
        .take(4)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    data.join("worktrees").join(format!("{name}-{hash}"))
}

/// `path` resolved as far as it exists (links and `..` followed), with what does not exist yet
/// put back on the end.
pub(super) fn resolved(path: &Path) -> PathBuf {
    let mut missing = Vec::new();
    let mut here = path;
    loop {
        if let Ok(found) = here.canonicalize() {
            let mut full = PathBuf::from(plain(&found));
            full.extend(missing.iter().rev());
            return full;
        }
        match (here.parent(), here.file_name()) {
            (Some(parent), Some(name)) => {
                missing.push(name.to_owned());
                here = parent;
            }
            _ => return path.to_path_buf(),
        }
    }
}

/// A folder as text for comparing: resolved ([`resolved`]), slash-separated, without a trailing
/// slash, and lower case on Windows (whose paths do not tell `C:\Repo` from `c:/repo`).
pub(crate) fn normalised(path: &Path) -> String {
    let mut text = plain(&resolved(path)).replace('\\', "/");
    while text.len() > 1 && text.ends_with('/') {
        text.pop();
    }
    if cfg!(windows) {
        text = text.to_lowercase();
    }
    text
}

/// Whether the normalised `folder` is `root` or inside it.
pub(crate) fn within(folder: &str, root: &str) -> bool {
    folder == root
        || folder
            .strip_prefix(root)
            .is_some_and(|rest| root.ends_with('/') || rest.starts_with('/'))
}

/// The branch name as a single folder name.
pub(super) fn folder_name(branch: &str) -> String {
    branch
        .chars()
        .map(|c| if c == '/' || c == '\\' { '-' } else { c })
        .collect()
}

/// A path as people write it: without Windows' `\\?\` prefix.
pub(super) fn plain(path: &Path) -> String {
    let shown = path.display().to_string();
    match shown.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => rest.to_string(),
        _ => shown,
    }
}

/// The folder a custom template starts with, up to its first placeholder (`/trees` for
/// `/trees/{repo}/{branch}`); `None` when that is no folder of its own (a drive or `/`).
pub(super) fn custom_root(template: &str) -> Option<PathBuf> {
    let fixed = &template[..template.find('{').unwrap_or(template.len())];
    let root = Path::new(fixed.get(..fixed.rfind(['/', '\\'])?)?);
    root.components()
        .any(|part| matches!(part, Component::Normal(_)))
        .then(|| root.to_path_buf())
}
