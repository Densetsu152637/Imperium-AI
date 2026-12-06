//! `session.merge`: a branch's file changes, applied to the session it was branched from.
//!
//! The branch (made with its own worktree) recorded the files of its branch point as a commit
//! on a private ref. For each repository, the source's files now (`ours`) and the branch's
//! files now (`theirs`) are snapshotted and merged three ways against that base in git objects
//! ([`crate::merge`]); the source's index, HEAD and branches are never touched. Every repository
//! is merged in memory first, and nothing is written when any file conflicts (or would be
//! written over an ignored file), a file the safety floor guards (`.env`, keys) would change, or
//! a repository could not be merged. Otherwise, holding the source's checkpoint lock so no turn
//! starts meanwhile, every repository's merge is checked against the disk before any is
//! written; then a checkpoint of the source is taken, so `session.rewind` undoes the merge, and
//! the changed files are written. Conversations are not merged: the source's journal gets a
//! notice, and its agent a short report at its next turn.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use imperium_policy::permissions::{CallKind, Target, safety_floor};
use imperium_protocol::methods::{
    MergeRepo, SessionMergeParams, SessionMergeResult, SessionWorktree,
};
use imperium_protocol::session::{AgentEvent, ROOT_AGENT, SessionEvent, SessionStatus};

use super::worktree_pane::WriterBranch;
use super::{DaemonState, Placement, same_path};
use crate::checkpoints::Files;
use crate::merge::{self, BranchBase, Checked, Outcome};
use crate::safe_git;

/// How much of the branch's last reply the source's agent is told.
const REPLY_CHARS: usize = 2_000;

/// How many changed files the report to the source's agent names.
const NAMED_FILES: usize = 40;

/// Makes each merge's temporary index names its own.
static MERGES: AtomicU64 = AtomicU64::new(0);

/// One repository's merge, worked out and not yet written.
struct Plan {
    top: PathBuf,
    ours: Files,
    tree: String,
}

impl DaemonState {
    /// `session.merge`.
    pub(crate) fn merge_branch(
        &self,
        params: &SessionMergeParams,
    ) -> Result<SessionMergeResult, String> {
        let branch = params.session_id.as_str();
        if self.is_archived(branch) {
            return Err("the branch is archived; unarchive it first".into());
        }
        let branch_session = self
            .session(branch)
            .ok_or_else(|| format!("no running session {branch}"))?;
        let branch_placement = self.placement(branch);
        let source = branch_placement
            .branched_from
            .as_ref()
            .map(|origin| origin.session_id.clone())
            .ok_or(
                "this session was not branched from another, so there is nothing to merge into",
            )?;
        if self.is_archived(&source) {
            return Err("the session it was branched from is archived; unarchive it first".into());
        }
        let source_session = self
            .session(&source)
            .ok_or_else(|| format!("the session it was branched from ({source}) is gone"))?;
        let source_placement = self.placement(&source);
        for (id, session) in [
            (branch, &branch_session),
            (source.as_str(), &source_session),
        ] {
            if self.turn_running(id, session) {
                return Err(format!(
                    "a turn is running in session {id}; wait for it to finish or stop it first"
                ));
            }
        }
        background_idle(&source, &source_session)?;
        // Worktrees of its own: a branch on its source's folders shares every file with it.
        let own = branch_placement.worktrees.iter().any(|tree| {
            !source_placement
                .worktrees
                .iter()
                .any(|other| other.path == tree.path)
        });
        if !own {
            return Ok(nothing(
                "the branch works in the same folders as its source, so there is nothing to merge",
            ));
        }
        if branch_placement.branch_base.is_empty() {
            return Err(
                "this branch was made before merging was possible; compare the files in \
                        the review pane"
                    .into(),
            );
        }

        // Refused before a dry run answers too, so a merge that would be refused is not offered.
        let checkpoints = self.checkpoints_of(&source).ok_or(
            "the session it was branched from keeps no checkpoints (sessions.checkpoints), so a \
             merge into it could not be undone and was not made",
        )?;

        // Each repository, merged in memory.
        let (repos, plans) = self.work_out_merges(
            branch,
            &branch_placement,
            &source_placement,
            &branch_placement.branch_base,
        );
        let blocked = repos.iter().any(|repo| {
            !repo.conflicts.is_empty() || !repo.skipped_secrets.is_empty() || repo.error.is_some()
        });
        let changed: usize = repos.iter().map(|repo| repo.changed.len()).sum();
        let mut result = SessionMergeResult {
            merged: false,
            nothing_to_merge: None,
            repos,
            checkpoint: None,
            archived: false,
        };
        if blocked {
            return Ok(result);
        }
        if changed == 0 {
            result.nothing_to_merge =
                Some("the branch changed no file its source does not already have".into());
            return Ok(result);
        }
        if params.dry_run {
            return Ok(result);
        }

        // Under the source's checkpoint lock: every repository checked, then a checkpoint of
        // the source, so a rewind undoes the merge, then the writes (put back from that
        // checkpoint if one fails). The errors are worded for the user.
        let title = self.summary(&branch_session).title;
        let title = if title.trim().is_empty() {
            "(untitled branch)".to_string()
        } else {
            title.lines().next().unwrap_or_default().trim().to_string()
        };
        let tops: Vec<PathBuf> = plans.iter().map(|plan| plan.top.clone()).collect();
        let done = checkpoints.merge_files(
            &tops,
            &format!("Merge of branch {title}"),
            || {
                background_idle(&source, &source_session)?;
                check_all(&plans)
            },
            |checked| write_all(&checked),
        )?;
        let Some((checkpoint, ())) = done else {
            result.nothing_to_merge =
                Some("the source already has every file the branch changed".into());
            for repo in &mut result.repos {
                repo.changed.clear();
            }
            return Ok(result);
        };
        result.checkpoint = Some(checkpoint.number);
        result.merged = true;

        // Tell the source: its journal, and its agent at its next turn.
        let files: Vec<&str> = result
            .repos
            .iter()
            .flat_map(|repo| repo.changed.iter().map(String::as_str))
            .collect();
        source_session.notify(SessionEvent::Notice {
            message: format!("Merged branch {title}: {} files", files.len()),
        });
        let reply = last_reply(&branch_session.subscribe_with_history().0);
        source_session.report(&report(&title, &files, reply.as_deref()));
        if params.archive_branch {
            result.archived = self.archive(branch).is_ok();
            if result.archived {
                self.clean_merged_worktrees(branch, &branch_placement, &source_placement);
            }
        }
        Ok(result)
    }

    /// With `worktrees.cleanup = "on-merge"`, removes the worktrees of its own that the branch
    /// `branch` worked in, once it is archived (a running session is never left without its
    /// folder): everything in them, uncommitted files included, was merged into the source's
    /// files, and the branch stays. Worktrees another session still works in are left alone.
    fn clean_merged_worktrees(
        &self,
        branch: &str,
        branch_placement: &Placement,
        source_placement: &Placement,
    ) {
        if self.worktree_settings().worktrees.cleanup != imperium_config::WorktreeCleanup::OnMerge {
            return;
        }
        let others = self.worktree_paths_in_use_except(branch);
        let own: Vec<SessionWorktree> = branch_placement
            .worktrees
            .iter()
            .filter(|tree| {
                !source_placement
                    .worktrees
                    .iter()
                    .any(|other| other.path == tree.path)
                    && !others.iter().any(|path| same_path(path, &tree.path))
            })
            .cloned()
            .collect();
        let (removed, failed) = crate::worktrees::remove(&own);
        if !failed.is_empty() {
            tracing::info!(session = %branch, ?failed, "worktrees kept after merging the branch");
        }
        for tree in own
            .iter()
            .filter(|tree| removed.iter().any(|root| same_path(root, &tree.path)))
        {
            self.drop_recorded(branch, &tree.path);
        }
    }

    /// `worktrees.merge` of a writer's worktree: its branch's commits applied to the files of
    /// the delegator session, three ways against the commit the branch started from, with
    /// nothing written when any file conflicts or a secret file would change, and a checkpoint
    /// of the delegator first (`session.rewind` undoes it). Refused while a turn runs in the
    /// delegator and while the writer's worktree has changes its branch lacks.
    pub(super) fn merge_writer(
        &self,
        delegator: &str,
        writer: &WriterBranch,
        dry_run: bool,
    ) -> Result<SessionMergeResult, String> {
        if self.is_archived(delegator) {
            return Err("the writer's session is archived; unarchive it first".into());
        }
        let session = self.session(delegator).ok_or_else(|| {
            format!("the writer's session ({delegator}) is not running; resume it first")
        })?;
        if self.turn_running(delegator, &session) {
            return Err(format!(
                "a turn is running in session {delegator}; wait for it to finish or stop it first"
            ));
        }
        let top = safe_git::toplevel(Path::new(&writer.repo))
            .ok_or_else(|| format!("{} is not a git working tree on this machine", writer.repo))?;
        if crate::worktrees::is_dirty(Path::new(&writer.root)) {
            return Err(
                "the writer's worktree has uncommitted changes, which merging its branch would \
                 leave out; commit or discard them first"
                    .into(),
            );
        }
        merge::require_git(&top)?;
        let tip = crate::worktrees::git(
            &top,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/heads/{}^{{commit}}", writer.branch),
            ],
        )
        .map_err(|_| format!("the writer's branch {} is gone", writer.branch))?;
        let index = self
            .paths
            .data_dir()
            .join("sessions")
            .join(format!("{delegator}.merge-index-writer.tmp"));
        let worked = merge::snapshot(&top, &index).and_then(|ours| {
            merge::three_way(&top, &writer.base, &ours.commit, &tip).map(|outcome| (ours, outcome))
        });
        let _ = std::fs::remove_file(&index);
        let (ours, outcome) = worked?;

        let mut repo = MergeRepo {
            repo: top.display().to_string(),
            changed: Vec::new(),
            conflicts: Vec::new(),
            skipped_secrets: Vec::new(),
            error: None,
        };
        let mut result = SessionMergeResult {
            merged: false,
            nothing_to_merge: None,
            repos: Vec::new(),
            checkpoint: None,
            archived: false,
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
            result.nothing_to_merge = Some(
                "the writer's branch changed no file its delegator does not already have".into(),
            );
            return Ok(result);
        }
        if dry_run {
            return Ok(result);
        }
        let checkpoints = self.checkpoints_of(delegator).ok_or(
            "the writer's session keeps no checkpoints (sessions.checkpoints), so a merge into it \
             could not be undone and was not made",
        )?;
        let checkpoint = checkpoints.keep_before_merge(
            std::slice::from_ref(&top),
            &format!("Merge of writer {}", writer.task),
        )?;
        result.checkpoint = Some(checkpoint.number);
        if let Err(error) = merge::apply(&top, &ours.files, &tree) {
            return Err(format!(
                "{error}; the files before the merge are in checkpoint {}, and rewinding the \
                 files to it undoes whatever was written",
                checkpoint.number
            ));
        }
        result.merged = true;
        session.notify(SessionEvent::Notice {
            message: format!(
                "Merged writer {} (branch {}): {} files",
                writer.task,
                writer.branch,
                files.len()
            ),
        });
        session.report(&writer_report(&writer.task, &writer.branch, &files));
        Ok(result)

    /// The session a branch was branched from, if it is a branch (`session.merge` holds both to
    /// the steering gate).
    pub(crate) fn branch_source(&self, id: &str) -> Option<String> {
        self.placement(id)
            .branched_from
            .map(|origin| origin.session_id)
    }

    /// Whether a turn runs in the session: by its checkpoints when it keeps them, else by its
    /// status.
    pub(super) fn turn_running(&self, id: &str, session: &imperium_engine::Session) -> bool {
        match self.checkpoints_of(id) {
            Some(checkpoints) => checkpoints.turn_running(),
            None => matches!(session.status().0, SessionStatus::Working),
        }
    }

    /// Merges each repository the branch recorded a base for, in memory: what would change,
    /// what conflicts, which secret files would change, and the plan to write the clean ones.
    /// A repository that could not be merged carries its error. The plans are only usable when
    /// every repository is clean.
    fn work_out_merges(
        &self,
        branch: &str,
        branch_placement: &Placement,
        source_placement: &Placement,
        bases: &[BranchBase],
    ) -> (Vec<MergeRepo>, Vec<Plan>) {
        let mut repos = Vec::new();
        let mut plans = Vec::new();
        let nonce = MERGES.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        for (k, base) in bases.iter().enumerate() {
            let index = self
                .paths
                .data_dir()
                .join("sessions")
                .join(format!("{branch}.merge-index-{pid}-{nonce}-{k}.tmp"));
            let source_dir = source_placement
                .worktrees
                .iter()
                .find(|tree| tree.folder == base.folder)
                .map_or(base.folder.as_str(), |tree| tree.path.as_str());
            let branch_dir = branch_placement
                .worktrees
                .iter()
                .find(|tree| tree.folder == base.folder)
                .map(|tree| tree.path.as_str());
            let named = safe_git::toplevel(Path::new(source_dir))
                .map_or_else(|| source_dir.to_string(), |top| top.display().to_string());
            let mut repo = MergeRepo {
                repo: named,
                changed: Vec::new(),
                conflicts: Vec::new(),
                skipped_secrets: Vec::new(),
                skipped_submodules: Vec::new(),
                error: None,
            };
            match merge_one(base, source_dir, branch_dir, &index) {
                Ok((top, ours, outcome)) => match outcome {
                    Outcome::Conflicts(files) => repo.conflicts = files,
                    Outcome::Clean {
                        tree,
                        changed,
                        submodules,
                    } => {
                        repo.skipped_submodules = submodules;
                        // A path where something the source's files do not have stands on
                        // disk (an ignored file) is a conflict: it is never written over.
                        match merge::steps(&top, &ours, &tree) {
                            Ok(steps) => repo.conflicts = steps.in_the_way,
                            Err(error) => repo.error = Some(error),
                        }
                        let (secrets, plain): (Vec<String>, Vec<String>) =
                            changed.into_iter().partition(|path| is_secret(path));
                        repo.skipped_secrets = secrets;
                        repo.changed = plain;
                        plans.push(Plan { top, ours, tree });
                    }
                },
                Err(error) => repo.error = Some(error),
            }
            let _ = std::fs::remove_file(&index);
            repos.push(repo);
        }
        (repos, plans)
    }

    /// Deletes the branch point refs a deleted session kept, in every repository its record,
    /// its worktrees, and the `recorded` meta file name.
    pub(super) fn forget_branch_base(
        &self,
        id: &str,
        placement: &Placement,
        recorded: &[BranchBase],
    ) {
        let mut tops: Vec<PathBuf> = recorded
            .iter()
            .chain(&placement.branch_base)
            .map(|base| PathBuf::from(&base.repo))
            .collect();
        tops.extend(
            placement
                .worktrees
                .iter()
                .filter_map(|tree| safe_git::toplevel(Path::new(&tree.path))),
        );
        tops.sort();
        tops.dedup();
        for top in tops {
            merge::forget_base(&top, id);
        }
    }
}

/// Refuses while a command the source's agent started in the background still runs: it could
/// write the files the merge writes.
fn background_idle(source: &str, session: &imperium_engine::Session) -> Result<(), String> {
    match session.workspace().processes().running() {
        0 => Ok(()),
        running => {
            let (verb, them) = if running == 1 {
                ("is", "it")
            } else {
                ("are", "them")
            };
            Err(format!(
                "{running} command{} the agent started in the background {verb} still running in \
                 session {source}; wait for {them} to finish or stop {them} first",
                if running == 1 { "" } else { "s" },
            ))
        }
    }
}

/// Checks every repository's merge against the disk before any is written, so the merge is all
/// or nothing. `None` when no repository has anything to write.
fn check_all(plans: &[Plan]) -> Result<Option<Vec<Checked>>, String> {
    let mut checked = Vec::new();
    for plan in plans {
        let repo = merge::check(&plan.top, &plan.ours, &plan.tree)
            .map_err(|error| format!("{}: {error}", plan.top.display()))?;
        checked.push(repo);
    }
    Ok((!checked.iter().all(Checked::is_empty)).then_some(checked))
}

/// Writes every checked repository's merge; an error names what could not be written.
fn write_all(checked: &[Checked]) -> Result<(), String> {
    let errors: Vec<String> = checked
        .iter()
        .filter_map(|repo| merge::write(repo).err())
        .collect();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

/// A result for a branch with nothing to merge.
fn nothing(reason: &str) -> SessionMergeResult {
    SessionMergeResult {
        merged: false,
        nothing_to_merge: Some(reason.to_string()),
        repos: Vec::new(),
        checkpoint: None,
        archived: false,
    }
}

/// Snapshots both sides of one repository and merges them against the branch point.
fn merge_one(
    base: &BranchBase,
    source_dir: &str,
    branch_dir: Option<&str>,
    index: &Path,
) -> Result<(PathBuf, Files, Outcome), String> {
    let branch_dir = branch_dir.ok_or("the branch has no worktree for this folder")?;
    let source_top = safe_git::toplevel(Path::new(source_dir))
        .ok_or_else(|| format!("{source_dir} is not in a git repository on this machine"))?;
    let branch_top = safe_git::toplevel(Path::new(branch_dir))
        .ok_or_else(|| format!("{branch_dir} is not in a git repository on this machine"))?;
    if source_top == branch_top {
        return Err("the branch and its source work in the same folder".into());
    }
    merge::require_git(&source_top)?;
    let ours = merge::snapshot(&source_top, index)?;
    // The branch's files are hashed into the repository's shared object store, so the merge
    // run in the source's folder sees them.
    let theirs = merge::snapshot(&branch_top, index)?;
    let outcome = merge::three_way(&source_top, &base.commit, &ours.commit, &theirs.commit)?;
    Ok((source_top, ours.files, outcome))
}

/// Whether the safety floor guards writing this repository file (`.env`, keys, a path in `.git`).
pub(super) fn is_secret(path: &str) -> bool {
    safety_floor(
        CallKind::Edit,
        &Target::Path {
            absolute: format!("/{path}"),
            relative: None,
        },
    )
}

/// What the branch's root agent last said (its latest turn's text), if anything.
fn last_reply(history: &[AgentEvent]) -> Option<String> {
    let mut said = String::new();
    let mut last = None;
    for event in history.iter().filter(|event| event.agent_id == ROOT_AGENT) {
        match &event.event {
            SessionEvent::TurnStarted { .. } => {
                if !said.trim().is_empty() {
                    last = Some(std::mem::take(&mut said));
                }
                said.clear();
            }
            SessionEvent::TextDelta { text } => said.push_str(text),
            _ => {}
        }
    }
    if !said.trim().is_empty() {
        last = Some(said);
    }
    last.map(|text| clip(text.trim(), REPLY_CHARS))
}

/// `text` cut to `limit` characters, with an ellipsis when it was cut.
fn clip(text: &str, limit: usize) -> String {
    let mut cut: String = text.chars().take(limit).collect();
    if text.chars().count() > limit {
        cut.push_str("...");
    }
    cut
}

/// What a delegator's agent is told after the user merged a writer's branch into its files.
fn writer_report(task: &str, branch: &str, files: &[String]) -> String {
    let mut text = format!(
        "The user merged writer {task}'s branch {branch} into your files: {} file{} changed on \
         disk.",
        files.len(),
        if files.len() == 1 { "" } else { "s" }
    );
    for file in files.iter().take(NAMED_FILES) {
        text.push_str(&format!("\n- {file}"));
    }
    if files.len() > NAMED_FILES {
        text.push_str(&format!("\n- and {} more", files.len() - NAMED_FILES));
    }
    text.push_str("\nRead a file again before you edit it.");
    text
}

/// What the source's agent is told: the branch, the files, the branch's last reply.
fn report(title: &str, files: &[&str], reply: Option<&str>) -> String {
    let mut text = format!(
        "The user merged the branch \"{}\" into this session's files: {} file{} changed on disk.",
        clip(title, 120),
        files.len(),
        if files.len() == 1 { "" } else { "s" }
    );
    for file in files.iter().take(NAMED_FILES) {
        text.push_str(&format!("\n- {file}"));
    }
    if files.len() > NAMED_FILES {
        text.push_str(&format!("\n- and {} more", files.len() - NAMED_FILES));
    }
    text.push_str(
        "\nRead a file again before you edit it. The branch's conversation was not merged.",
    );
    match reply {
        Some(reply) => text.push_str(&format!("\nThe branch's last reply:\n{reply}")),
        None => text.push_str("\nThe branch has said nothing."),
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkpoints::{self, HashCache};

    /// A repository with `a.txt`, and the plan of a clean merge that rewrites it: the other side
    /// made `a.txt` say `theirs`, this side kept it.
    fn planned(dir: &tempfile::TempDir) -> Plan {
        let top = safe_git::plain(&dir.path().canonicalize().unwrap());
        let git = |args: &[&str]| {
            let ok = std::process::Command::new("git")
                .arg("-C")
                .arg(&top)
                .args(["-c", "user.email=t@t", "-c", "user.name=t"])
                .args(["-c", "commit.gpgsign=false"])
                .args(args)
                .output()
                .unwrap()
                .status
                .success();
            assert!(ok, "git {args:?}");
        };
        git(&["init", "-q"]);
        std::fs::write(top.join("a.txt"), "base\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);
        let index = dir.path().join("index.tmp");
        let base = merge::snapshot(&top, &index).unwrap();
        std::fs::write(top.join("a.txt"), "theirs\n").unwrap();
        let theirs = merge::snapshot(&top, &index).unwrap();
        checkpoints::restore(&top, &base.files, &mut HashCache::default()).unwrap();
        let ours = merge::snapshot(&top, &index).unwrap();
        let Outcome::Clean { tree, .. } =
            merge::three_way(&top, &base.commit, &ours.commit, &theirs.commit).unwrap()
        else {
            panic!("a clean merge");
        };
        Plan {
            top,
            ours: ours.files,
            tree,
        }
    }

    #[test]
    fn every_repository_is_checked_before_any_is_written() {
        let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let plans = [planned(&one), planned(&two)];
        // The second repository's file changed after the merge was worked out.
        std::fs::write(plans[1].top.join("a.txt"), "edited meanwhile\n").unwrap();
        let refused = check_all(&plans).unwrap_err();
        assert!(refused.contains("a.txt"), "{refused}");
        for (plan, expected) in plans.iter().zip(["base\n", "edited meanwhile\n"]) {
            assert_eq!(
                std::fs::read_to_string(plan.top.join("a.txt")).unwrap(),
                expected,
                "nothing was written in either repository"
            );
        }

        // Both clean: both are written.
        std::fs::write(plans[1].top.join("a.txt"), "base\n").unwrap();
        let checked = check_all(&plans).unwrap().expect("something to write");
        write_all(&checked).unwrap();
        for plan in &plans {
            assert_eq!(
                std::fs::read_to_string(plan.top.join("a.txt")).unwrap(),
                "theirs\n"
            );
        }
    }

    #[test]
    fn the_report_names_files_and_clips_the_reply() {
        let files: Vec<String> = (0..45).map(|n| format!("f{n}.txt")).collect();
        let named: Vec<&str> = files.iter().map(String::as_str).collect();
        let text = report("Try B", &named, Some(&"x".repeat(10)));
        assert!(text.contains("45 files changed"), "{text}");
        assert!(
            text.contains("- f39.txt") && !text.contains("- f40.txt"),
            "{text}"
        );
        assert!(text.contains("- and 5 more"), "{text}");
        assert_eq!(
            clip(&"y".repeat(3000), REPLY_CHARS).chars().count(),
            REPLY_CHARS + 3
        );
        assert_eq!(clip("short", REPLY_CHARS), "short");
    }

    #[test]
    fn secrets_are_the_files_the_floor_guards() {
        assert!(is_secret(".env"));
        assert!(is_secret("config/server.pem"));
        assert!(!is_secret("src/main.rs"));
    }

    #[test]
    fn the_last_reply_is_the_latest_turns_text() {
        let event = |event: SessionEvent| AgentEvent {
            agent_id: ROOT_AGENT.to_string(),
            event,
        };
        let history = vec![
            event(SessionEvent::TurnStarted {
                text: "one".into(),
                attachments: Vec::new(),
            }),
            event(SessionEvent::TextDelta {
                text: "first".into(),
            }),
            event(SessionEvent::TurnStarted {
                text: "two".into(),
                attachments: Vec::new(),
            }),
            event(SessionEvent::TextDelta { text: "sec".into() }),
            event(SessionEvent::TextDelta { text: "ond".into() }),
        ];
        assert_eq!(last_reply(&history).as_deref(), Some("second"));
        assert_eq!(last_reply(&[]), None);
    }
}
