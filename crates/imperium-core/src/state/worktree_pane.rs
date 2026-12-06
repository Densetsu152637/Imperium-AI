//! The Worktrees pane's methods (`worktrees.list`, `.remove`, `.merge`, `.sync`): every git
//! worktree of the repositories the daemon's environments use, whoever made it, and the actions
//! on them.
//!
//! What made a worktree comes from the daemon's own records: a session's meta file (and a
//! running session's placement) names the worktrees it was started on, and a writer subagent's
//! record (`<session>.writers.json`) the ones its writers work in. Git's own list of the
//! repository supplies the rest, which are `external` and never touched automatically.
//!
//! Merging goes through the engines that already exist: a branch session's worktree through
//! `session.merge` ([`DaemonState::merge_branch`]), a writer's branch three ways into its
//! delegator's files ([`DaemonState::merge_writer`]), and syncing a worktree with its base line
//! through the same three-way merge ([`crate::merge`]). Nothing is written on a conflict.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use imperium_protocol::methods::{
    MergeRepo, SessionMergeParams, SessionWorktree, WorktreeInfo, WorktreeOwner,
    WorktreesListParams, WorktreesListResult, WorktreesMergeParams, WorktreesMergeResult,
    WorktreesRemoveParams, WorktreesRemoveResult, WorktreesSyncParams, WorktreesSyncResult,
};
use imperium_protocol::session::SessionEvent;

use super::merge::is_secret;
use super::{DaemonState, same_path, write_meta};
use crate::merge::{self, Outcome};
use crate::safe_git;
use crate::worktrees as trees;

/// A worktree a session or a writer recorded.
struct Owned {
    /// The worktree's folder as recorded.
    path: String,
    owner: WorktreeOwner,
    environment_id: Option<String>,
    /// The repository the record names (a writer's is its delegator's checkout).
    repo: String,
    /// The commit it started from, when recorded.
    base: Option<String>,
}

/// One listed worktree, with what the actions need beyond what the list shows.
struct Row {
    info: WorktreeInfo,
    /// The folder as the owner's record spells it (a session's `path`, a writer's `root`).
    recorded: Option<String>,
    /// The recorded start commit of a writer's worktree.
    writer_base: Option<String>,
    /// The commit the worktree's base line is at now.
    tip: Option<String>,
}

fn read_json(path: &Path) -> Option<serde_json::Value> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
}

fn owner(kind: &str, session: Option<&str>, task: Option<&str>) -> WorktreeOwner {
    WorktreeOwner {
        kind: kind.to_string(),
        session_id: session.map(str::to_string),
        task_id: task.map(str::to_string),
    }
}

impl DaemonState {
    /// Every worktree a session or a writer recorded: running sessions' placements, the meta
    /// files of the rest (archived or not resumed yet), and the writers' records.
    fn recorded_worktrees(&self) -> Vec<Owned> {
        let mut found = Vec::new();
        let mut environment_of: HashMap<String, Option<String>> = HashMap::new();
        let placements: Vec<(String, super::Placement)> = self
            .placements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|(id, placement)| (id.clone(), placement.clone()))
            .collect();
        for (id, placement) in placements {
            environment_of.insert(id.clone(), placement.environment_id.clone());
            for tree in placement.worktrees {
                found.push(Owned {
                    path: tree.path,
                    owner: owner("session", Some(id.as_str()), None),
                    environment_id: placement.environment_id.clone(),
                    repo: tree.repo,
                    base: tree.base,
                });
            }
        }
        let dir = self.paths.data_dir().join("sessions");
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return found;
        };
        let names: Vec<String> = entries
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        for name in &names {
            let Some(id) = name.strip_suffix(".meta.json") else {
                continue;
            };
            if environment_of.contains_key(id) {
                continue;
            }
            let Some(meta) = read_json(&dir.join(name)) else {
                continue;
            };
            let environment = meta["environment_id"].as_str().map(str::to_string);
            environment_of.insert(id.to_string(), environment.clone());
            let recorded: Vec<SessionWorktree> =
                serde_json::from_value(meta["worktrees"].clone()).unwrap_or_default();
            for tree in recorded {
                found.push(Owned {
                    path: tree.path,
                    owner: owner("session", Some(id), None),
                    environment_id: environment.clone(),
                    repo: tree.repo,
                    base: tree.base,
                });
            }
        }
        for name in &names {
            let Some(id) = name.strip_suffix(".writers.json") else {
                continue;
            };
            for writer in crate::writers::GitWriterTrees::listed(&self.journal_path(id)) {
                found.push(Owned {
                    path: writer.root,
                    owner: owner("writer", Some(id), Some(writer.task.as_str())),
                    environment_id: environment_of.get(id).cloned().flatten(),
                    repo: writer.repo,
                    base: Some(writer.base),
                });
            }
        }
        found
    }

    /// The repositories to list, as folders inside them, and the environment each belongs to.
    fn worktree_repositories(
        &self,
        environment: Option<&str>,
        recorded: &[Owned],
    ) -> (Vec<PathBuf>, HashMap<String, String>) {
        let mut tops = Vec::new();
        let mut environment_of = HashMap::new();
        for env in self.environments.list() {
            if env.runtime.is_remote() || environment.is_some_and(|wanted| wanted != env.id) {
                continue;
            }
            for folder in &env.folders {
                if let Some(top) = trees::repository(Path::new(folder)) {
                    environment_of
                        .entry(trees::key(&top))
                        .or_insert_with(|| env.id.clone());
                    tops.push(top);
                }
            }
        }
        if environment.is_none() {
            tops.extend(recorded.iter().map(|owned| PathBuf::from(&owned.repo)));
        }
        (tops, environment_of)
    }

    /// The worktrees of the repositories `environment` (or every environment) uses, by
    /// repository with the main checkout first. `sizes` measures the disk each takes (a walk).
    fn worktree_rows(&self, environment: Option<&str>, sizes: bool) -> Vec<Row> {
        let recorded = self.recorded_worktrees();
        let recorded_keys: Vec<String> = recorded
            .iter()
            .map(|owned| trees::key(Path::new(&owned.path)))
            .collect();
        let (tops, environment_of) = self.worktree_repositories(environment, &recorded);
        let base_setting = self.worktree_settings().worktrees.base;
        let mut tips: HashMap<String, Option<String>> = HashMap::new();
        let mut seen = HashSet::new();
        let mut rows = Vec::new();
        for top in tops {
            let Ok(listed) = trees::listed(&top) else {
                continue;
            };
            let Some(main) = listed.first() else {
                continue;
            };
            let main_path = main.path.clone();
            let main_key = trees::key(Path::new(&main_path));
            if !seen.insert(main_key.clone()) {
                continue;
            }
            for item in &listed {
                let key = trees::key(Path::new(&item.path));
                let owned = recorded_keys
                    .iter()
                    .position(|known| *known == key)
                    .map(|at| &recorded[at]);
                let target_repo = owned.map_or(main_path.as_str(), |owned| owned.repo.as_str());
                let tip = tips
                    .entry(target_repo.to_string())
                    .or_insert_with(|| trees::base_tip(Path::new(target_repo), &base_setting))
                    .clone();
                let (ahead, behind, base) = match (&tip, &item.head) {
                    (Some(tip), Some(head)) if !item.main => {
                        let (ahead, behind) = trees::divergence(Path::new(&main_path), tip, head);
                        let base = owned
                            .and_then(|owned| owned.base.clone())
                            .or_else(|| trees::merge_base(Path::new(&main_path), tip, head));
                        (ahead, behind, base)
                    }
                    _ => (0, 0, None),
                };
                let (bytes, bytes_capped) = if sizes && !item.main {
                    trees::disk_use(Path::new(&item.path))
                } else {
                    (0, false)
                };
                let info = WorktreeInfo {
                    path: item.path.clone(),
                    repo: main_path.clone(),
                    branch: item.branch.clone(),
                    base,
                    ahead,
                    behind,
                    dirty: trees::is_dirty(Path::new(&item.path)),
                    bytes,
                    bytes_capped,
                    main: item.main,
                    owner: owned.map_or_else(
                        || owner("external", None, None),
                        |owned| owned.owner.clone(),
                    ),
                    environment_id: owned
                        .and_then(|owned| owned.environment_id.clone())
                        .or_else(|| environment_of.get(&main_key).cloned()),
                };
                rows.push(Row {
                    recorded: owned.map(|owned| owned.path.clone()),
                    writer_base: owned
                        .filter(|owned| owned.owner.kind == "writer")
                        .and_then(|owned| owned.base.clone()),
                    tip,
                    info,
                });
            }
        }
        rows.sort_by(|a, b| {
            (&a.info.repo, !a.info.main, &a.info.path).cmp(&(
                &b.info.repo,
                !b.info.main,
                &b.info.path,
            ))
        });
        rows
    }

    /// The listed worktree at `path`.
    fn find_worktree(&self, path: &str) -> Result<Row, String> {
        let wanted = trees::key(Path::new(path));
        self.worktree_rows(None, false)
            .into_iter()
            .find(|row| trees::key(Path::new(&row.info.path)) == wanted)
            .ok_or_else(|| {
                format!("{path} is not a worktree of a repository Imperium's environments use")
            })
    }

    /// `worktrees.list`.
    pub(crate) fn list_worktrees(
        &self,
        params: &WorktreesListParams,
    ) -> Result<WorktreesListResult, String> {
        let rows = self.worktree_rows(params.environment_id.as_deref(), true);
        Ok(WorktreesListResult {
            worktrees: rows.into_iter().map(|row| row.info).collect(),
        })
    }

    /// A running session whose folders are inside the worktree at `tree`.
    fn running_in(&self, tree: &str) -> Option<String> {
        let wanted = trees::key(Path::new(tree));
        let placements: Vec<(String, super::Placement)> = self
            .placements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|(id, placement)| (id.clone(), placement.clone()))
            .collect();
        placements
            .into_iter()
            .filter(|(id, _)| self.session(id).is_some())
            .find(|(_, placement)| {
                placement
                    .folders
                    .iter()
                    .chain(placement.worktrees.iter().map(|tree| &tree.path))
                    .any(|folder| Path::new(&trees::key(Path::new(folder))).starts_with(&wanted))
            })
            .map(|(id, _)| id)
    }

    /// `worktrees.remove`.
    pub(crate) fn remove_worktree(
        &self,
        params: &WorktreesRemoveParams,
    ) -> Result<WorktreesRemoveResult, String> {
        let row = self.find_worktree(&params.path)?;
        let info = &row.info;
        if info.main {
            return Err(format!(
                "{} is the repository's main checkout, which is never removed",
                info.path
            ));
        }
        if let Some(id) = self.running_in(&info.path) {
            return Err(format!(
                "session {id} is working in this worktree; archive or delete it first"
            ));
        }
        let delegator = info.owner.session_id.as_deref();
        if info.owner.kind == "writer"
            && !params.force
            && delegator.is_some_and(|id| self.session(id).is_some())
        {
            return Err(format!(
                "a writer's worktree is kept for the life of its session ({}); remove it anyway \
                 with force, or archive the session",
                delegator.unwrap_or_default()
            ));
        }
        if !params.force {
            if info.dirty {
                return Err(format!(
                    "{} has uncommitted changes; remove it anyway with force",
                    info.path
                ));
            }
            if info.ahead > 0 {
                return Err(format!(
                    "{} has {} commit{} its base line lacks (unmerged); remove it anyway with \
                     force (its branch stays)",
                    info.path,
                    info.ahead,
                    if info.ahead == 1 { "" } else { "s" }
                ));
            }
        }
        trees::remove_one(Path::new(&info.repo), Path::new(&info.path), params.force)?;
        if let (Some(id), Some(recorded)) = (delegator, row.recorded.as_deref()) {
            if info.owner.kind == "writer" {
                crate::writers::GitWriterTrees::forget_tree(&self.journal_path(id), recorded);
            } else {
                self.drop_recorded(id, recorded);
            }
        }
        Ok(WorktreesRemoveResult {
            path: info.path.clone(),
            branch: info.branch.clone(),
        })
    }

    /// Forgets that session `session` was started on the worktree recorded as `recorded` (it
    /// was removed): in its placement, its archived summary and its meta file, so resuming it
    /// does not point at a folder that is gone.
    pub(super) fn drop_recorded(&self, session: &str, recorded: &str) {
        if let Some(placement) = self
            .placements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(session)
        {
            placement.worktrees.retain(|tree| tree.path != recorded);
        }
        if let Some(summary) = self.archived_map().get_mut(session) {
            summary.worktrees.retain(|tree| tree.path != recorded);
        }
        let path = self.meta_path(session);
        if let Some(mut meta) = read_json(&path) {
            let kept: Vec<SessionWorktree> =
                serde_json::from_value::<Vec<SessionWorktree>>(meta["worktrees"].clone())
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|tree| tree.path != recorded)
                    .collect();
            meta["worktrees"] = serde_json::to_value(&kept).unwrap_or(serde_json::Value::Null);
            let _ = write_meta(&path, &meta.to_string());
        }
    }

    /// `worktrees.merge`.
    pub(crate) fn merge_worktree(
        &self,
        params: &WorktreesMergeParams,
    ) -> Result<WorktreesMergeResult, String> {
        let row = self.find_worktree(&params.path)?;
        let info = &row.info;
        if info.main {
            return Err(format!(
                "{} is the repository's main checkout; merge branches into it with git",
                info.path
            ));
        }
        let session = info.owner.session_id.clone().unwrap_or_default();
        match info.owner.kind.as_str() {
            "session" => {
                let placement = self.placement(&session);
                let Some(origin) = placement.branched_from else {
                    return Err(if self.session(&session).is_none() {
                        format!("session {session} is not running; unarchive it first")
                    } else {
                        format!(
                            "session {session} was not branched from another, so there is nothing \
                             to merge its worktree into; merge its branch with git or a pull \
                             request"
                        )
                    });
                };
                let merge = self.merge_branch(&SessionMergeParams {
                    session_id: session,
                    dry_run: params.dry_run,
                    archive_branch: params.archive_branch,
                })?;
                Ok(WorktreesMergeResult {
                    removed: !params.dry_run && merge.merged && !Path::new(&info.path).exists(),
                    merge,
                    into_session: Some(origin.session_id),
                })
            }
            "writer" => {
                let writer = WriterBranch {
                    task: info.owner.task_id.clone().unwrap_or_default(),
                    branch: info
                        .branch
                        .clone()
                        .ok_or("the writer's worktree has no branch")?,
                    root: info.path.clone(),
                    repo: self.writer_repo(&row),
                    base: row
                        .writer_base
                        .clone()
                        .ok_or("the writer's start commit is not recorded")?,
                };
                let merge = self.merge_writer(&session, &writer, params.dry_run)?;
                let removed = merge.merged && self.remove_merged_writer(&session, &row);
                Ok(WorktreesMergeResult {
                    merge,
                    into_session: Some(session),
                    removed,
                })
            }
            _ => Err(format!(
                "{} was not made by Imperium, so it cannot be merged here; merge its branch with \
                 git",
                info.path
            )),
        }
    }

    /// The delegator's checkout a writer's worktree merges into, as its record names it.
    fn writer_repo(&self, row: &Row) -> String {
        let id = row.info.owner.session_id.as_deref().unwrap_or_default();
        let recorded = row.recorded.as_deref().unwrap_or_default();
        crate::writers::GitWriterTrees::listed(&self.journal_path(id))
            .into_iter()
            .find(|writer| writer.root == recorded)
            .map_or_else(|| row.info.repo.clone(), |writer| writer.repo)
    }

    /// With `worktrees.cleanup = "on-merge"`, removes the merged writer's worktree (clean, and
    /// its branch is merged; the delegator has no turn running, so the writer is not either).
    fn remove_merged_writer(&self, session: &str, row: &Row) -> bool {
        if self.worktree_settings().worktrees.cleanup != imperium_config::WorktreeCleanup::OnMerge {
            return false;
        }
        let Some(recorded) = row.recorded.as_deref() else {
            return false;
        };
        match trees::remove_one(Path::new(&row.info.repo), Path::new(&row.info.path), false) {
            Ok(_) => {
                crate::writers::GitWriterTrees::forget_tree(&self.journal_path(session), recorded);
                true
            }
            Err(error) => {
                tracing::info!(%session, %error, "the merged writer's worktree was kept");
                false
            }
        }
    }

    /// `worktrees.sync`.
    pub(crate) fn sync_worktree(
        &self,
        params: &WorktreesSyncParams,
    ) -> Result<WorktreesSyncResult, String> {
        let row = self.find_worktree(&params.path)?;
        let info = &row.info;
        if info.main {
            return Err(format!(
                "{} is the repository's main checkout; it is the base line",
                info.path
            ));
        }
        let Some(id) = info.owner.session_id.as_deref() else {
            return Err(format!(
                "{} was not made by Imperium, so it is not brought up to date here; use git in \
                 that worktree",
                info.path
            ));
        };
        let running = self.session(id);
        if let Some(session) = &running
            && self.turn_running(id, session)
        {
            return Err(format!(
                "a turn is running in session {id}; wait for it to finish or stop it first"
            ));
        }
        let top = safe_git::toplevel(Path::new(&info.path))
            .ok_or_else(|| format!("{} is not a git working tree on this machine", info.path))?;
        merge::require_git(&top)?;
        let tip = row
            .tip
            .clone()
            .ok_or("the worktree's base line has no commit to bring in")?;
        let head = safe_git::head(&top).ok_or("the worktree has no commit yet")?;
        let base = trees::merge_base(&top, &head, &tip)
            .ok_or("the worktree and its base line have no commit in common")?;
        let mut result = WorktreesSyncResult {
            synced: false,
            nothing_to_sync: None,
            repos: Vec::new(),
        };
        if base == tip {
            result.nothing_to_sync =
                Some("the worktree already has every commit of its base line".into());
            return Ok(result);
        }
        let index = self.paths.data_dir().join("sessions").join(format!(
            "worktree-sync-{}.tmp",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |since| since.as_nanos())
        ));
        let worked = merge::snapshot(&top, &index).and_then(|ours| {
            merge::three_way(&top, &base, &ours.commit, &tip).map(|outcome| (ours, outcome))
        });
        let _ = std::fs::remove_file(&index);
        let (ours, outcome) = worked?;
        let mut repo = MergeRepo {
            repo: info.path.clone(),
            changed: Vec::new(),
            conflicts: Vec::new(),
            skipped_secrets: Vec::new(),
            error: None,
        };
        let tree = match outcome {
            Outcome::Conflicts(files) => {
                repo.conflicts = files;
                result.repos.push(repo);
                return Ok(result);
            }
            Outcome::Clean { tree, changed } => {
                let (secrets, plain): (Vec<String>, Vec<String>) =
                    changed.into_iter().partition(|path| is_secret(path));
                repo.skipped_secrets = secrets;
                repo.changed = plain;
                tree
            }
        };
        let blocked = !repo.skipped_secrets.is_empty();
        let files = repo.changed.clone();
        result.repos.push(repo);
        if blocked {
            return Ok(result);
        }
        if files.is_empty() {
            result.nothing_to_sync = Some(
                "the base line's new commits change no file the worktree does not already have"
                    .into(),
            );
            return Ok(result);
        }
        if params.dry_run {
            return Ok(result);
        }
        // A session's own worktree is part of its files: a checkpoint first, when it keeps them.
        if info.owner.kind == "session"
            && let Some(checkpoints) = self.checkpoints_of(id)
        {
            checkpoints.keep_before_merge(
                std::slice::from_ref(&top),
                "Bring the base line's commits into the worktree",
            )?;
        }
        merge::apply(&top, &ours.files, &tree)?;
        result.synced = true;
        if let Some(session) = running {
            session.notify(SessionEvent::Notice {
                message: format!(
                    "Brought {} files from the base line into the worktree",
                    files.len()
                ),
            });
            session.report(&format!(
                "The user brought the base line's new commits into the worktree {}: {} file{} \
                 changed on disk, uncommitted. Read a file again before you edit it.",
                info.path,
                files.len(),
                if files.len() == 1 { "" } else { "s" }
            ));
        }
        Ok(result)
    }
}

/// A writer's branch to merge into its delegator's files.
pub(super) struct WriterBranch {
    pub(super) task: String,
    pub(super) branch: String,
    /// The writer's worktree.
    pub(super) root: String,
    /// The delegator's checkout the branch merges into.
    pub(super) repo: String,
    /// The commit the branch was made from.
    pub(super) base: String,
}
