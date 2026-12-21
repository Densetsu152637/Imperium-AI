use super::*;

/// When sessions start on worktrees (`worktrees.mode`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorktreeMode {
    /// A request for a worktree shares the folders instead, with a notice, as outside git.
    Off,
    /// A session asks for a worktree (`worktree: true`), and a writer subagent has one
    /// (`access: "write"`): today's behaviour.
    #[default]
    OnRequest,
    /// Every new session in a git environment starts on a worktree unless it asks not to.
    PerSession,
}

/// Where worktrees are made (`worktrees.location`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorktreeLocation {
    /// `<repo>/.worktrees/<branch>`, excluded from git: today's place.
    #[default]
    InRepo,
    /// `<data>/worktrees/<repo name>-<8 hex of the repository path's hash>/<branch>`.
    Data,
    /// `<repo>/../<repo name>.worktrees/<branch>`.
    Sibling,
    /// `worktrees.custom_path`, with `{repo}`, `{branch}`, `{session}` and `{task}` filled in.
    Custom,
}

/// When a session's worktrees are removed on their own (`worktrees.cleanup`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorktreeCleanup {
    /// Only `session.delete` with `remove_worktrees` removes them: today's behaviour.
    #[default]
    Manual,
    /// Archiving a session removes its and its writers' worktrees.
    OnArchive,
    /// A clean merge of a session's branch removes the merged worktree.
    OnMerge,
}

/// The `{repo}`-style template of `worktrees.custom_path` when `sessions.worktree_dir` is
/// migrated: today's layout, `<worktree_dir>/<repo>/<branch>`.
const MIGRATED_CUSTOM_SUFFIX: &str = "{repo}/{branch}";

/// The worktree place that applies once `sessions.worktree_dir` is taken into account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveWorktreeLocation {
    pub location: WorktreeLocation,
    /// The template when `location` is [`WorktreeLocation::Custom`], else empty.
    pub custom_path: String,
}

impl EffectiveWorktreeLocation {
    /// Where a worktree goes, for showing: `<repo>` and `<branch>` stand for the parts filled in
    /// per worktree, and a custom template is shown as it is.
    pub fn display_path(&self, data_dir: &Path) -> String {
        match self.location {
            WorktreeLocation::InRepo => "<repo>/.worktrees/<branch>".into(),
            WorktreeLocation::Data => {
                format!("{}/worktrees/<repo>-<hash>/<branch>", data_dir.display())
            }
            WorktreeLocation::Sibling => "<repo>/../<repo>.worktrees/<branch>".into(),
            WorktreeLocation::Custom => self.custom_path.clone(),
        }
    }
}

/// `[worktrees]`: how git worktrees are made and cleaned up. Every key is the user's to set: an
/// environment's `.imperium/config.toml` cannot change them. The defaults keep the behaviour
/// from before the section existed.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct WorktreeSettings {
    pub mode: WorktreeMode,
    pub location: WorktreeLocation,
    /// The template for `location = "custom"`: an absolute path with `{repo}`, `{branch}`,
    /// `{session}` and `{task}`.
    pub custom_path: String,
    /// What a session's or writer's branch name starts with.
    pub branch_prefix: String,
    /// What new worktrees start from: `head` (the repository's current HEAD), `default` (the
    /// remote's default branch, else HEAD) or a ref name.
    pub base: String,
    pub cleanup: WorktreeCleanup,
    /// Automatic cleanup never removes a worktree with uncommitted changes or commits its
    /// base lacks.
    pub keep_unmerged: bool,
    /// Most worktrees the daemon makes per repository; a new one is refused above it.
    pub max_worktrees: u32,
    /// Most gigabytes the worktrees the daemon made may take per repository.
    pub max_disk_gb: u32,
}

impl Default for WorktreeSettings {
    fn default() -> Self {
        WorktreeSettings {
            mode: WorktreeMode::OnRequest,
            location: WorktreeLocation::InRepo,
            custom_path: String::new(),
            branch_prefix: "imperium/".into(),
            base: "head".into(),
            cleanup: WorktreeCleanup::Manual,
            keep_unmerged: true,
            max_worktrees: 20,
            max_disk_gb: 50,
        }
    }
}

impl WorktreeSettings {
    /// The place worktrees go: `location`, except that a set `sessions.worktree_dir` stands in
    /// for a `location` left at its default as `custom` with today's layout
    /// (`<worktree_dir>/<repo>/<branch>`). To put worktrees in the repository again, clear
    /// `sessions.worktree_dir`.
    pub fn effective_location(&self, sessions: &SessionSettings) -> EffectiveWorktreeLocation {
        let location = self.chosen_location();
        if location == WorktreeLocation::InRepo
            && let Some(dir) = sessions
                .worktree_dir
                .as_ref()
                .filter(|dir| !dir.as_os_str().is_empty())
        {
            return EffectiveWorktreeLocation {
                location: WorktreeLocation::Custom,
                custom_path: plain_folder_template(&dir.to_string_lossy()),
            };
        }
        let custom_path = match location {
            WorktreeLocation::Custom if !self.custom_path.contains(['{', '}']) => {
                plain_folder_template(self.custom_path.trim())
            }
            WorktreeLocation::Custom => self.custom_path.trim().to_string(),
            _ => String::new(),
        };
        EffectiveWorktreeLocation {
            location,
            custom_path,
        }
    }

    /// `location`, except that `custom` with no `custom_path` yet is a pending choice and
    /// counts as the default `in-repo` (with no warning) until the path is set.
    pub fn chosen_location(&self) -> WorktreeLocation {
        if self.location == WorktreeLocation::Custom && self.custom_path.trim().is_empty() {
            WorktreeLocation::InRepo
        } else {
            self.location
        }
    }

    /// The warning for a `sessions.worktree_dir` that `location` supersedes: set alongside a
    /// `location` other than the default, it no longer applies ([`Self::effective_location`]).
    /// The key is kept; the warning names it so the user can remove it.
    pub fn superseded_worktree_dir(&self, sessions: &SessionSettings) -> Option<String> {
        let dir = sessions
            .worktree_dir
            .as_ref()
            .filter(|dir| !dir.as_os_str().is_empty())?;
        let location = self.chosen_location();
        (location != WorktreeLocation::InRepo).then(|| {
            format!(
                "sessions.worktree_dir {} is superseded by worktrees.location = {:?} and has no \
                 effect; remove it (Settings → Worktrees, or imperium config set \
                 sessions.worktree_dir with no value)",
                dir.display(),
                location.as_str()
            )
        })
    }

    /// The folders that hold worktrees whatever the repository, for checks of where agents may
    /// write: `<data>/worktrees` for `data`, and for `custom` (a migrated `sessions.worktree_dir`
    /// included) the template's static part, up to the folder before its first placeholder.
    /// `in-repo` and `sibling` put worktrees inside or beside each repository, so they name no
    /// fixed folder. An environment's own worktree folder is not included: it is per environment.
    pub fn worktree_roots(&self, sessions: &SessionSettings, data_dir: &Path) -> Vec<PathBuf> {
        let effective = self.effective_location(sessions);
        match effective.location {
            WorktreeLocation::InRepo | WorktreeLocation::Sibling => Vec::new(),
            WorktreeLocation::Data => vec![data_dir.join("worktrees")],
            WorktreeLocation::Custom => template_root(&effective.custom_path).into_iter().collect(),
        }
    }
}

/// A plain folder (a `custom_path` without braces, or a migrated `sessions.worktree_dir`) as a
/// template: `<folder>/{repo}/{branch}`, the folder kept as given apart from trailing separators.
fn plain_folder_template(folder: &str) -> String {
    let folder = folder.trim_end_matches(['/', '\\']);
    format!("{folder}/{MIGRATED_CUSTOM_SUFFIX}")
}

/// The folder a `custom_path` template's worktrees all go under: the text before the first
/// placeholder, cut back to its last path separator. `None` when nothing fixed is left.
fn template_root(template: &str) -> Option<PathBuf> {
    let fixed = template.split('{').next().unwrap_or_default();
    let end = fixed.rfind(['/', '\\'])?;
    let root = &fixed[..=end];
    let trimmed = root.trim_end_matches(['/', '\\']);
    // A root folder (`/` or `C:\`) keeps its separator.
    let root = if trimmed.is_empty() || trimmed.ends_with(':') {
        root
    } else {
        trimmed
    };
    Some(PathBuf::from(root))
}

impl WorktreeLocation {
    /// The value as written in the config file.
    pub fn as_str(self) -> &'static str {
        match self {
            WorktreeLocation::InRepo => "in-repo",
            WorktreeLocation::Data => "data",
            WorktreeLocation::Sibling => "sibling",
            WorktreeLocation::Custom => "custom",
        }
    }
}

impl WorktreeSettings {
    /// Whether `prefix` can start a branch name: git accepts `<prefix>x` as a branch (the check
    /// `git check-ref-format --branch` makes), the folder made for the branch is a valid name
    /// on Windows too (no `"`, `<`, `>` or `|`, no part ending in a dot), and the prefix ends
    /// in `/` or `-` (or is empty).
    pub fn valid_branch_prefix(prefix: &str) -> bool {
        if prefix.is_empty() {
            return true;
        }
        if !(prefix.ends_with('/') || prefix.ends_with('-')) {
            return false;
        }
        if prefix.starts_with('-') || prefix.starts_with('/') || prefix.starts_with('.') {
            return false;
        }
        let forbidden = |c: char| {
            c.is_control()
                || c.is_whitespace()
                || matches!(
                    c,
                    '~' | '^' | ':' | '?' | '*' | '[' | '\\' | '"' | '<' | '>' | '|'
                )
        };
        if prefix.chars().any(forbidden)
            || prefix.contains("..")
            || prefix.contains("@{")
            || prefix.contains("//")
            || prefix == "@"
        {
            return false;
        }
        // No path component of the prefix may start with a dot, or end in a dot or `.lock`.
        prefix
            .split('/')
            .all(|part| !part.starts_with('.') && !part.ends_with('.') && !part.ends_with(".lock"))
    }

    /// Checks the keys that span or constrain each other.
    pub fn validate(&self) -> Result<(), String> {
        if !Self::valid_branch_prefix(&self.branch_prefix) {
            return Err(format!(
                "worktrees.branch_prefix {:?} is not a valid start for a git branch name",
                self.branch_prefix
            ));
        }
        self.validate_custom_path()?;
        if self.base.trim().is_empty()
            || self.base.starts_with('-')
            || self
                .base
                .chars()
                .any(|c| c.is_control() || c.is_whitespace())
        {
            return Err(format!(
                "worktrees.base {:?} must be \"head\", \"default\" or a ref name",
                self.base
            ));
        }
        if self.max_worktrees == 0 {
            return Err("worktrees.max_worktrees must be at least 1".into());
        }
        if self.max_disk_gb == 0 {
            return Err("worktrees.max_disk_gb must be at least 1".into());
        }
        Ok(())
    }

    /// Checks `location = "custom"` and the `custom_path` template.
    fn validate_custom_path(&self) -> Result<(), String> {
        let custom = self.custom_path.trim();
        // `location = "custom"` with no path yet is a pending choice, not an error: it resolves
        // as `in-repo` ([`Self::chosen_location`]), so the two keys can be set in either order.
        if custom.is_empty() {
            return Ok(());
        }
        if !Path::new(custom).is_absolute() {
            return Err(format!(
                "worktrees.custom_path {custom:?} must be an absolute path"
            ));
        }
        // A plain folder (no braces) gets `/{repo}/{branch}` ([`plain_folder_template`]). A
        // template without one of these would make every worktree at the same folder.
        if custom.contains(['{', '}'])
            && !["{branch}", "{session}", "{task}"]
                .iter()
                .any(|placeholder| custom.contains(placeholder))
        {
            return Err(format!(
                "worktrees.custom_path {custom:?} is a template without {{branch}}, {{session}} \
                 or {{task}}, so every worktree would get the same folder: add one, or give a \
                 plain folder (worktrees then go in <folder>/<repo>/<branch>)"
            ));
        }
        Ok(())
    }

    /// Puts back the defaults for a branch prefix or a custom path template that
    /// [`Self::validate`] would refuse, so a bad value in the user's file costs only that
    /// setting and not the daemon's start. A `custom` location with no usable template goes
    /// back to `in-repo`. Returns one warning per value ignored, for [`crate::Config::warnings`].
    pub(crate) fn drop_invalid(&mut self) -> Vec<String> {
        let defaults = WorktreeSettings::default();
        let mut warnings = Vec::new();
        if !Self::valid_branch_prefix(&self.branch_prefix) {
            warnings.push(format!(
                "ignored worktrees.branch_prefix {:?}: it is not a valid start for a git branch name; using {:?}",
                self.branch_prefix, defaults.branch_prefix
            ));
            self.branch_prefix = defaults.branch_prefix;
        }
        if let Err(message) = self.validate_custom_path() {
            warnings.push(format!(
                "ignored worktrees.custom_path and worktrees.location: {message}; worktrees go in the repository"
            ));
            self.custom_path = String::new();
            self.location = WorktreeLocation::InRepo;
        }
        warnings
    }
}

/// `[workspaces]`: the folder that holds a working folder for every environment: its
/// `Memory.md` and one scratch folder per session (see
/// docs/14-projects-and-automation.md#environment-working-folders-implemented). Changing it moves what is
/// there to the new place.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct WorkspacesSettings {
    /// The folder, absolute. Unset: `<data>/workspaces`.
    pub root: Option<PathBuf>,
}

impl WorkspacesSettings {
    /// The folder in use: the setting, else `<data>/workspaces`.
    pub fn root(&self, paths: &crate::Paths) -> PathBuf {
        match self
            .root
            .as_ref()
            .filter(|root| !root.as_os_str().is_empty())
        {
            Some(root) => root.clone(),
            None => default_workspaces_root(paths),
        }
    }
}

/// `<data>/workspaces`, where environments' working folders are kept unless `workspaces.root`
/// says otherwise.
pub fn default_workspaces_root(paths: &crate::Paths) -> PathBuf {
    paths.data_dir().join("workspaces")
}
