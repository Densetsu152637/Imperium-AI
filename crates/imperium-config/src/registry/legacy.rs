use super::*;

/// The one-time migration of the local-models switch (`models.local.enabled`), run at the
/// daemon's first start of the version that introduced it. With the switch unset in every layer
/// and no `models.local.migrated`, it writes the switch to the user's file explicitly: true when
/// local models were set up before ([`crate::Settings::has_local_setup`], or a non-empty
/// download folder such as `<data>/models`), else false. It also sets `models.local.migrated`,
/// after which an unset switch means off and nothing is inferred. Returns the value written,
/// or `None` when it had already run or the switch was set explicitly (which only records the
/// marker).
pub fn migrate_local_switch(
    paths: &Paths,
    env: impl IntoIterator<Item = (String, String)>,
) -> Result<Option<bool>, SetError> {
    let env: Vec<(String, String)> = env.into_iter().collect();
    let config = load(paths, None, env.clone()).map_err(|error| SetError::UserFile {
        path: paths.user_config_file(),
        message: error.to_string(),
    })?;
    let done = config
        .explain("models.local.migrated")
        .is_some_and(|set| set.value.as_bool() == Some(true));
    if done {
        return Ok(None);
    }
    let explicit = config.explain("models.local.enabled").is_some();
    let mut written = None;
    if !explicit {
        // Unmigrated, so this infers from the settings.
        let settings = config.settings().map_err(|error| SetError::UserFile {
            path: paths.user_config_file(),
            message: error.to_string(),
        })?;
        let downloads = settings.models.download_dir(paths.data_dir());
        let downloaded =
            std::fs::read_dir(&downloads).is_ok_and(|mut found| found.next().is_some());
        written = Some(settings.models.local.enabled || downloaded);
    }
    edit_written_keys(
        paths,
        env,
        &["models.local.enabled", "models.local.migrated"],
        |document| {
            if let Some(on) = written {
                edit(document, "models.local.enabled", Some(on.into()))?;
            }
            edit(document, "models.local.migrated", Some(true.into()))
        },
    )?;
    Ok(written)
}

/// The deprecated `sessions.worktree_dir` and what moving it to `[worktrees]` does
/// ([`move_legacy_worktree_dir`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyWorktreeDir {
    /// The folder as set; `None` when no layer sets it (then there is nothing to move).
    pub dir: Option<String>,
    /// The layer that sets it.
    pub source: Option<Source>,
    /// Whether it decides where worktrees go: it is valid and `worktrees.location` is left at
    /// `in-repo`. Otherwise a non-default location supersedes it, or it is ignored as invalid.
    pub in_effect: bool,
    /// The `worktrees.custom_path` it becomes (with `worktrees.location = "custom"`) when it is
    /// in effect: the same folders as today, `<dir>/{repo}/{branch}`.
    pub custom_path: Option<String>,
    /// Why it cannot be moved here; `None` when it can.
    pub refused: Option<String>,
    /// Whether the user file was rewritten.
    pub moved: bool,
}

/// Moves `sessions.worktree_dir` out of the user's `config.toml`: while it is in effect it is
/// written as `worktrees.location = "custom"` with `worktrees.custom_path = "<dir>/{repo}/{branch}"`
/// (so worktrees keep going to the same folders), and the old key is removed; when a set
/// `worktrees.location` supersedes it, or it is ignored as invalid, it is only removed. Only the
/// user file is written: a value from an environment variable or the app settings file is
/// refused (`refused` says where to change it), and so is a move whose `[worktrees]` keys another
/// layer would override. With `dry_run`, or nothing to move, nothing is written. Never run on
/// load: the user starts it.
pub fn move_legacy_worktree_dir(
    paths: &Paths,
    env: impl IntoIterator<Item = (String, String)>,
    dry_run: bool,
) -> Result<LegacyWorktreeDir, SetError> {
    const KEY: &str = "sessions.worktree_dir";
    let env: Vec<(String, String)> = env.into_iter().collect();
    let unreadable = |error: ConfigError| SetError::UserFile {
        path: paths.user_config_file(),
        message: error.to_string(),
    };
    let config = load(paths, None, env.clone()).map_err(unreadable)?;
    let set = config
        .explain(KEY)
        .and_then(|explained| Some((explained.value.as_str()?, explained.source.cloned())))
        .filter(|(dir, _)| !dir.is_empty())
        .map(|(dir, source)| (dir.to_string(), source));
    let Some((dir, source)) = set else {
        return Ok(LegacyWorktreeDir {
            dir: None,
            source: None,
            in_effect: false,
            custom_path: None,
            refused: None,
            moved: false,
        });
    };
    let settings = config.settings().map_err(unreadable)?;
    let effective = settings.worktrees.effective_location(&settings.sessions);
    let in_effect = settings.sessions.worktree_dir.is_some()
        && settings.worktrees.chosen_location() == crate::WorktreeLocation::InRepo;
    let custom_path = in_effect.then_some(effective.custom_path);
    let other_layer = |key: &str| {
        config
            .explain(key)
            .and_then(|explained| explained.source)
            .filter(|source| !matches!(source, Source::Default | Source::User(_)))
            .map(|source| {
                format!(
                    "{key} is set by the {source}, which Imperium does not rewrite; change or \
                     remove it there"
                )
            })
    };
    let refused = other_layer(KEY).or_else(|| {
        in_effect
            .then(|| {
                ["worktrees.location", "worktrees.custom_path"]
                    .into_iter()
                    .find_map(other_layer)
            })
            .flatten()
    });
    let mut result = LegacyWorktreeDir {
        dir: Some(dir),
        source,
        in_effect,
        custom_path,
        refused,
        moved: false,
    };
    if dry_run || result.refused.is_some() {
        return Ok(result);
    }
    let custom_path = result.custom_path.clone();
    edit_written_keys(
        paths,
        env,
        &[KEY, "worktrees.custom_path", "worktrees.location"],
        |document| {
            if let Some(template) = custom_path {
                edit(document, "worktrees.custom_path", Some(template.into()))?;
                edit(document, "worktrees.location", Some("custom".into()))?;
            }
            edit(document, KEY, None)
        },
    )?;
    result.moved = true;
    Ok(result)
}
