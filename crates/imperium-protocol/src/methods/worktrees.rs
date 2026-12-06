use super::branching::{MergeRepo, SessionMergeResult};
use super::*;

// ---- The Worktrees pane ----
//
// All four methods are the user's own calls: they are answered only to a process of the user's
// own on the local socket (`-32005` to a token holder, a phone, an agent's command or a server
// connection), since they list, write and delete the user's files.

/// `worktrees.list`: every git worktree of the repositories the daemon's environments use, each
/// tagged with what made it: a session, a writer subagent, or nothing the daemon recorded
/// (`external`, such as one the user made with `git worktree add`). Each carries its branch, the
/// commit it started from, how far ahead of and behind its base it is, whether it has
/// uncommitted changes, and the disk it takes (a walk that never follows links and stops after
/// 200,000 entries, kept for a minute).
#[derive(Debug)]
pub struct WorktreesList;

impl Method for WorktreesList {
    const NAME: &'static str = "worktrees.list";
    type Params = WorktreesListParams;
    type Result = WorktreesListResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct WorktreesListParams {
    /// Only the repositories this environment's local folders are in; every environment's when
    /// absent.
    #[serde(default)]
    #[ts(optional)]
    pub environment_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct WorktreesListResult {
    /// By repository, the main checkout first.
    pub worktrees: Vec<WorktreeInfo>,
}

/// One git worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct WorktreeInfo {
    /// The worktree's folder.
    pub path: String,
    /// The repository's main checkout, which the worktrees of one repository share.
    pub repo: String,
    /// The branch checked out; absent when HEAD is detached.
    #[serde(default)]
    #[ts(optional)]
    pub branch: Option<String>,
    /// The commit it started from (what the daemon recorded, else the merge base with the
    /// repository's own HEAD).
    #[serde(default)]
    #[ts(optional)]
    pub base: Option<String>,
    /// Commits on the worktree's branch that its base line (`worktrees.base`) lacks.
    pub ahead: u32,
    /// Commits on the base line that the worktree's branch lacks.
    pub behind: u32,
    /// Whether it has uncommitted changes or untracked files.
    pub dirty: bool,
    /// Bytes under the folder, not following links; 0 for the main checkout.
    #[ts(type = "number")]
    pub bytes: u64,
    /// Whether the walk stopped at its entry limit, so `bytes` is a lower bound.
    pub bytes_capped: bool,
    /// Whether this is the repository's main checkout, which is never removed.
    pub main: bool,
    /// What made it.
    pub owner: WorktreeOwner,
    /// The environment the owner works in, or one of the environments whose folders are in the
    /// repository.
    #[serde(default)]
    #[ts(optional)]
    pub environment_id: Option<String>,
}

/// What made a worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct WorktreeOwner {
    /// `session`: a session was started on it; `writer`: a writer subagent works or worked in
    /// it for `session_id`; `external`: nothing the daemon recorded made it.
    #[ts(type = "\"session\" | \"writer\" | \"external\"")]
    pub kind: String,
    /// The session (for a writer, its delegator).
    #[serde(default)]
    #[ts(optional)]
    pub session_id: Option<String>,
    /// The writer's task id.
    #[serde(default)]
    #[ts(optional)]
    pub task_id: Option<String>,
}

/// `worktrees.remove`: removes a linked worktree and keeps its branch (the way `session.delete`
/// with `remove_worktrees` does). Refuses the main checkout, a worktree a running session works
/// in, and, without `force`, one with uncommitted changes or commits its base lacks.
#[derive(Debug)]
pub struct WorktreesRemove;

impl Method for WorktreesRemove {
    const NAME: &'static str = "worktrees.remove";
    type Params = WorktreesRemoveParams;
    type Result = WorktreesRemoveResult;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct WorktreesRemoveParams {
    /// The worktree's folder, as `worktrees.list` gave it.
    pub path: String,
    /// Remove it although it holds uncommitted changes or unmerged commits.
    #[serde(default)]
    pub force: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct WorktreesRemoveResult {
    /// The folder removed.
    pub path: String,
    /// The branch it was on, which stays.
    #[serde(default)]
    #[ts(optional)]
    pub branch: Option<String>,
}

/// `worktrees.merge`: merges a worktree's branch into where its owner works. A branch session's
/// worktree goes through `session.merge`; a writer's branch is merged three ways into its
/// delegator's files (the writer's start commit as base, the branch's tip as theirs), after a
/// checkpoint of the delegator, with nothing written on any conflict or secret file. A worktree
/// nothing recorded cannot be merged here. With `worktrees.cleanup = "on-merge"` the merged
/// worktree is removed afterwards when nothing works in it.
#[derive(Debug)]
pub struct WorktreesMerge;

impl Method for WorktreesMerge {
    const NAME: &'static str = "worktrees.merge";
    type Params = WorktreesMergeParams;
    type Result = WorktreesMergeResult;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct WorktreesMergeParams {
    pub path: String,
    /// Only report what would happen; nothing is written.
    #[serde(default)]
    pub dry_run: bool,
    /// For a branch session's worktree: archive the branch after a clean merge.
    #[serde(default)]
    pub archive_branch: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct WorktreesMergeResult {
    /// What the merge did or would do, as `session.merge` reports it.
    pub merge: SessionMergeResult,
    /// The session whose files the merge changed.
    #[serde(default)]
    #[ts(optional)]
    pub into_session: Option<String>,
    /// Whether the merged worktree was removed (`worktrees.cleanup = "on-merge"`).
    #[serde(default)]
    pub removed: bool,
}

/// `worktrees.sync`: brings the commits the worktree's base line gained since it started into a
/// worktree the daemon made, three ways (the merge base as base, the worktree's files as ours,
/// the base line's tip as theirs). The files are written uncommitted; on any conflict or secret
/// file nothing is written and they are reported.
#[derive(Debug)]
pub struct WorktreesSync;

impl Method for WorktreesSync {
    const NAME: &'static str = "worktrees.sync";
    type Params = WorktreesSyncParams;
    type Result = WorktreesSyncResult;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct WorktreesSyncParams {
    pub path: String,
    /// Only report what would happen; nothing is written.
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct WorktreesSyncResult {
    /// Whether the worktree's files were changed (never for a dry run or a refusal).
    pub synced: bool,
    /// Why there is nothing to bring in.
    #[serde(default)]
    #[ts(optional)]
    pub nothing_to_sync: Option<String>,
    /// The repository's outcome: files written (or that a dry run would write), conflicts.
    #[serde(default)]
    pub repos: Vec<MergeRepo>,
}
