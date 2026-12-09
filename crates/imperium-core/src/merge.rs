//! Three-way merging of two working trees' files, in git objects.
//!
//! The merge never touches a repository's index, HEAD or branches, and runs nothing a
//! repository's config names (everything goes through [`crate::safe_git`]). Each side is
//! snapshotted the way a checkpoint is (every file git would see, hashed as it is, into a tree
//! of the daemon's own temporary index, then a commit on no branch), and `git merge-tree
//! --write-tree --merge-base=<base>` merges the three commits in memory. A working tree merged
//! with a base and a tip that are git commits (the worktrees pane) is taken as git would commit
//! it ([`as_committed`]), so line endings converted on checkout are not changes. Only a clean
//! answer is applied, in two phases: [`check`] reads every file about to change again (it must
//! be as it was when the merge was worked out) and refuses a path where something the merge
//! does not know stands on disk (an ignored file); [`write`] then removes files, the deepest
//! first, and writes the rest. Conflict markers are never written, and submodules are never moved.
//!
//! This module knows tops and commits, not sessions: `session.merge` (`state/merge.rs`) and the
//! worktrees pane use it.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use serde::{Deserialize, Serialize};

use crate::checkpoints::{self, Entry, Files, HashCache};
use crate::safe_git::{self, command, run, text};

/// Where a branch's base commits live in a repository, one ref per repository of the branch:
/// `refs/imperium/branches/<branch session id>/<k>`.
pub(crate) const BRANCH_REFS: &str = "refs/imperium/branches";

/// Fewest git version that has `git merge-tree --merge-base` (2.40).
const GIT_MINOR: u32 = 40;

/// The branch point of one repository of a branch: its files, as a commit on a private ref.
/// Recorded in the branch's meta file next to `branched_from`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct BranchBase {
    /// The environment folder the branch's worktree stands in for.
    pub(crate) folder: String,
    /// A working tree of the repository the commit and its ref are in.
    pub(crate) repo: String,
    /// The commit holding the files at the branch point.
    pub(crate) commit: String,
}

/// One side of a merge: a working tree's files as they are, kept as a commit.
#[derive(Debug)]
pub(crate) struct Snapshot {
    pub(crate) commit: String,
    pub(crate) files: Files,
}

/// What merging two commits gives.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// The merged tree, the files it changes from `ours`, and the submodule pointers it would
    /// move (skipped: a merge never moves one).
    Clean {
        tree: String,
        changed: Vec<String>,
        submodules: Vec<String>,
    },
    /// Files changed differently on both sides.
    Conflicts(Vec<String>),
}

/// The ref keeping the base commit of the branch's `k`th repository.
fn base_ref(branch: &str, k: usize) -> String {
    format!("{BRANCH_REFS}/{branch}/{k}")
}

/// Refuses on a git without `merge-tree --merge-base` (older than 2.40).
pub(crate) fn require_git(top: &Path) -> Result<(), String> {
    let out = run(command(top).arg("--version"))?;
    let shown = text(&out);
    if version_at_least(&shown, GIT_MINOR) {
        Ok(())
    } else {
        Err(format!(
            "merging needs git 2.{GIT_MINOR} or newer; this machine has {shown}"
        ))
    }
}

/// Whether `git --version` output (`git version 2.43.0.windows.1`) names 2.`minor` or newer.
fn version_at_least(shown: &str, minor: u32) -> bool {
    let Some(number) = shown.strip_prefix("git version ") else {
        return false;
    };
    let mut parts = number.split('.').map(|part| part.parse::<u32>().ok());
    match (parts.next().flatten(), parts.next().flatten()) {
        (Some(major), Some(found)) => major > 2 || (major == 2 && found >= minor),
        _ => false,
    }
}

/// Snapshots the files git would see in the working tree at `top` (tracked files that exist and
/// untracked ones that are not ignored, byte for byte) as a commit on no branch, built in the
/// temporary index at `index` and never in the repository's own.
pub(crate) fn snapshot(top: &Path, index: &Path) -> Result<Snapshot, String> {
    let files = checkpoints::working_files(top, &mut HashCache::default())?;
    let tree = checkpoints::write_tree(top, &files, index)?;
    let commit = checkpoints::commit_tree(top, &tree, None, "Imperium merge snapshot")?;
    Ok(Snapshot { commit, files })
}

/// Keeps `files` as the base of the branch's `k`th repository: a commit on its private ref.
/// Returns the commit.
pub(crate) fn keep_base(
    top: &Path,
    branch: &str,
    k: usize,
    files: &Files,
    index: &Path,
) -> Result<String, String> {
    let tree = checkpoints::write_tree(top, files, index)?;
    let message = format!("Imperium branch point of session {branch}");
    let commit = checkpoints::commit_tree(top, &tree, None, &message)?;
    run(command(top).args(["update-ref", &base_ref(branch, k), &commit]))?;
    Ok(commit)
}

/// The uncommitted changes in the working tree at `top`, by path: tracked files edited or
/// staged, and untracked files that are not ignored.
///
/// Edits are found by content, not by the index's stat data: `git status` counts a file whose
/// size differs from the index's record as edited without reading it, and a branch's worktree
/// is checked out by git (CRLF under `core.autocrlf=true`) and then has the branch point
/// written into it byte for byte (LF), so every file would count as edited though committing
/// would change nothing. `git diff` compares such a file's content and leaves it out.
pub(crate) fn uncommitted(top: &Path) -> Result<Vec<String>, String> {
    let diff = |cached: bool| {
        let mut call = command(top);
        // A repository's config cannot turn off the content check of stat-only changes.
        call.args(["-c", "diff.autoRefreshIndex=true", "diff"]);
        if cached {
            call.arg("--cached");
        }
        call.args([
            "--name-only",
            "-z",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
        ]);
        run(&mut call)
    };
    let edited = diff(false)?;
    let staged = diff(true)?;
    let untracked = run(command(top).args(["ls-files", "--others", "--exclude-standard", "-z"]))?;
    let paths: BTreeSet<String> = [edited, staged, untracked]
        .iter()
        .flat_map(|out| out.split(|byte| *byte == 0))
        .filter(|path| !path.is_empty())
        .map(|path| String::from_utf8_lossy(path).into_owned())
        .collect();
    Ok(paths.into_iter().collect())
}

/// The paths where the snapshot `files` of the working tree at `top` is not what its HEAD
/// commits: a file added, removed, or with other content. Content is compared as git would
/// commit it: a file whose bytes differ from HEAD's blob only by the repository's own
/// conversions (line endings) is the same when the file on disk is still the bytes the
/// snapshot took and git, applying those conversions, hashes it to HEAD's blob. Empty when the
/// snapshot is HEAD's state, so only committed work is merged.
pub(crate) fn differs_from_head(top: &Path, files: &Files) -> Result<Vec<String>, String> {
    against_head(top, files).map(|(_, differ)| differ)
}

/// HEAD's files at `top`, and the paths where `files` differ from them as
/// [`differs_from_head`] counts it.
fn against_head(top: &Path, files: &Files) -> Result<(Files, Vec<String>), String> {
    let head = checkpoints::commit_files(top, "HEAD")?;
    let mut differ: Vec<String> = Vec::new();
    let mut convert: Vec<(&String, &str, &str)> = Vec::new();
    let paths: BTreeSet<&String> = head.keys().chain(files.keys()).collect();
    for path in paths {
        match (head.get(path), files.get(path)) {
            (Some(committed), Some(taken)) if committed.sha == taken.sha => {}
            // A submodule's commit or a link's target is not file content git converts, and
            // hashing the path would read the folder or follow the link: it differs.
            (Some(committed), Some(taken))
                if [committed, taken]
                    .iter()
                    .any(|entry| entry.mode == "160000" || entry.mode == "120000") =>
            {
                differ.push(path.clone())
            }
            (Some(committed), Some(taken)) => {
                convert.push((path, committed.sha.as_str(), taken.sha.as_str()))
            }
            _ => differ.push(path.clone()),
        }
    }
    for batch in convert.chunks(256) {
        let mut input = Vec::new();
        for (path, ..) in batch {
            input.extend_from_slice(path.as_bytes());
            input.push(b'\n');
        }
        let hash = |filters: bool| -> Result<Vec<String>, String> {
            let mut git = command(top);
            git.arg("hash-object");
            if !filters {
                git.arg("--no-filters");
            }
            let out = safe_git::run_with_input(git.arg("--stdin-paths"), input.clone())?;
            let shas: Vec<String> = String::from_utf8_lossy(&out)
                .lines()
                .map(str::to_string)
                .collect();
            if shas.len() == batch.len() {
                Ok(shas)
            } else {
                Err("git hash-object returned the wrong number of ids".into())
            }
        };
        let (raw, committed) = (hash(false)?, hash(true)?);
        for ((path, head_sha, taken_sha), (raw, converted)) in
            batch.iter().zip(raw.iter().zip(&committed))
        {
            if raw != taken_sha || converted != head_sha {
                differ.push((*path).clone());
            }
        }
    }
    differ.sort();
    Ok((head, differ))
}

/// The snapshot `ours` of the working tree at `top` as git would commit it: a file that differs
/// from HEAD's blob only by the repository's own conversions (a text file checked out with CRLF
/// under `core.autocrlf=true`, whose blob holds LF) takes HEAD's blob. Merged against a base
/// and a tip that are git commits, the bytes on disk would otherwise make every such file a
/// change of this side, and a file the other side changed a conflict. Other files are kept as
/// they are: a file edited and not committed keeps its bytes (CRLF), so where the other side
/// changed it too, the merge reports a conflict git would have merged (a known limit, on the
/// safe side; a sync refuses uncommitted work anyway), and a file a filter cleans (git-lfs) is
/// merged as it is on disk. `index` is a temporary index for the commit, when one is needed.
pub(crate) fn as_committed(top: &Path, ours: &Snapshot, index: &Path) -> Result<Snapshot, String> {
    let same = || Snapshot {
        commit: ours.commit.clone(),
        files: ours.files.clone(),
    };
    if safe_git::head(top).is_none() {
        return Ok(same());
    }
    let (head, differ) = against_head(top, &ours.files)?;
    let differ: BTreeSet<&String> = differ.iter().collect();
    let converted: Vec<&String> = ours
        .files
        .iter()
        .filter(|(path, entry)| {
            !differ.contains(path)
                && head
                    .get(*path)
                    .is_some_and(|committed| committed.sha != entry.sha)
        })
        .map(|(path, _)| path)
        .collect();
    // A file a filter cleans (git-lfs) would have its committed form, not its content, written
    // back by a merge that changes it: it is merged as it is on disk, as before.
    let filtered = with_filter(top, &converted)?;
    let mut files = ours.files.clone();
    for path in converted {
        if filtered.contains(path) {
            continue;
        }
        if let (Some(entry), Some(committed)) = (files.get_mut(path), head.get(path)) {
            entry.sha.clone_from(&committed.sha);
        }
    }
    if files == ours.files {
        return Ok(same());
    }
    let tree = checkpoints::write_tree(top, &files, index)?;
    let commit = checkpoints::commit_tree(top, &tree, None, "Imperium merge snapshot")?;
    Ok(Snapshot { commit, files })
}

/// The paths among `paths` that a `filter` attribute names a filter for (`git check-attr`).
fn with_filter(top: &Path, paths: &[&String]) -> Result<BTreeSet<String>, String> {
    let mut found = BTreeSet::new();
    for batch in paths.chunks(256) {
        let mut input = Vec::new();
        for path in batch {
            input.extend_from_slice(path.as_bytes());
            input.push(0);
        }
        let out = safe_git::run_with_input(
            command(top).args(["check-attr", "-z", "--stdin", "filter"]),
            input,
        )?;
        // Records of three fields: the path, the attribute's name, its value.
        let fields: Vec<&[u8]> = out.split(|byte| *byte == 0).collect();
        for record in fields.chunks(3) {
            if let [path, _, value] = record
                && !matches!(*value, b"unspecified" | b"unset")
            {
                found.insert(String::from_utf8_lossy(path).into_owned());
            }
        }
    }
    Ok(found)
}

/// The files the working tree should hold after a merge worked out from `committed` (the disk's
/// snapshot `disk` as git would commit it, [`as_committed`]) gave `merged`: the disk's files with
/// only the merge's own changes made, so a file it does not change keeps its bytes on disk.
pub(crate) fn onto_disk(disk: &Files, committed: &Files, merged: &Files) -> Files {
    let mut target = disk.clone();
    for path in checkpoints::differing(committed, merged) {
        match merged.get(&path) {
            Some(entry) => {
                target.insert(path, entry.clone());
            }
            None => {
                target.remove(&path);
            }
        }
    }
    target
}

/// Deletes the base refs of branch session `branch` in the repository at `top`.
pub(crate) fn forget_base(top: &Path, branch: &str) {
    let prefix = format!("{BRANCH_REFS}/{branch}/");
    let Ok(out) = run(command(top).args(["for-each-ref", "--format=%(refname)", &prefix])) else {
        return;
    };
    for name in String::from_utf8_lossy(&out).lines() {
        if name.starts_with(&prefix) {
            let _ = run(command(top).args(["update-ref", "-d", name]));
        }
    }
}

/// Merges `theirs` into `ours`, both commits holding files, against `base` (`git merge-tree
/// --write-tree --merge-base`), in the repository at `top`. Nothing is written to the working
/// tree, the index or any ref; a clean merge's tree is in the object store.
pub(crate) fn three_way(
    top: &Path,
    base: &str,
    ours: &str,
    theirs: &str,
) -> Result<Outcome, String> {
    let output = command(top)
        .args([
            "merge-tree",
            "--write-tree",
            "--name-only",
            "--no-messages",
            "-z",
            &format!("--merge-base={base}"),
            ours,
            theirs,
        ])
        .output()
        .map_err(|error| format!("could not run git: {error}"))?;
    match output.status.code() {
        Some(0) => {
            let tree = output
                .stdout
                .split(|byte| *byte == 0)
                .next()
                .map(|field| String::from_utf8_lossy(field).trim().to_string())
                .filter(|tree| !tree.is_empty())
                .ok_or("git merge-tree answered with no tree")?;
            let before = checkpoints::commit_files(top, ours)?;
            let after = checkpoints::commit_files(top, &tree)?;
            Ok(Outcome::Clean {
                tree,
                changed: checkpoints::differing(&before, &after),
                submodules: submodules(&before, &after),
            })
        }
        Some(1) => {
            // The merged tree's id, then each conflicted file once.
            let names: BTreeSet<String> = output
                .stdout
                .split(|byte| *byte == 0)
                .skip(1)
                .filter(|field| !field.is_empty())
                .map(|field| String::from_utf8_lossy(field).into_owned())
                .collect();
            Ok(Outcome::Conflicts(names.into_iter().collect()))
        }
        _ => {
            // The repository's own merge drivers are turned off in the daemon's git, so a merge
            // reaching a file that uses one fails instead of running it.
            let drivers = safe_git::neutralised_merge_drivers(top);
            if drivers.is_empty() {
                Err(format!(
                    "git merge-tree failed: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                ))
            } else {
                Err(format!(
                    "this repository's own config sets the merge driver {}, a program Imperium \
                     does not run, so the files that use it could not be merged",
                    drivers.join(", ")
                ))
            }
        }
    }
}

/// The changed submodule pointers between `before` and `after`: a merge never moves a
/// submodule, so these are reported as skipped.
fn submodules(before: &Files, after: &Files) -> Vec<String> {
    let mut paths: BTreeSet<&String> = BTreeSet::new();
    paths.extend(before.keys());
    paths.extend(after.keys());
    paths
        .into_iter()
        .filter(|path| {
            let (a, b) = (before.get(*path), after.get(*path));
            a != b
                && (a.is_some_and(|entry| entry.mode == SUBMODULE)
                    || b.is_some_and(|entry| entry.mode == SUBMODULE))
        })
        .cloned()
        .collect()
}

/// The mode git gives a submodule's pointer.
const SUBMODULE: &str = "160000";

/// What stands on disk at a path a merge writes and `ours` does not have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Found {
    Nothing,
    /// A file or a link, by the path the disk spells it with (on a case-insensitive disk it may
    /// differ from the path asked about only in case).
    File(String),
    /// A folder, with every file and link under it, by the paths the disk spells them with.
    Folder(Vec<String>),
}

/// The order a merge's changes are written in, and what is in their way.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Steps {
    /// Removed first, the deepest paths first, so a folder the merge empties is gone before a
    /// file takes its name, and a case-only rename (`Readme.md` to `README.md`) on a
    /// case-insensitive disk removes the old name before the new one is written.
    pub(crate) removals: Vec<String>,
    /// Then written.
    pub(crate) writes: Vec<(String, Entry)>,
    /// Paths the merge would write where something `ours` does not have stands on disk (an
    /// ignored file, or a folder holding one): refused as conflicts, never overwritten.
    pub(crate) in_the_way: Vec<String>,
}

impl Steps {
    /// Every path the merge writes or removes, sorted.
    pub(crate) fn paths(&self) -> Vec<String> {
        let mut paths: Vec<String> = self
            .removals
            .iter()
            .cloned()
            .chain(self.writes.iter().map(|(path, _)| path.clone()))
            .collect();
        paths.sort();
        paths
    }
}

/// Orders the changes from `ours` to `merged` and finds what is in their way, asking `probe`
/// what stands on disk at a path. Pure, so a case-insensitive disk can be simulated.
pub(crate) fn order(ours: &Files, merged: &Files, probe: impl Fn(&str) -> Found) -> Steps {
    let changed = checkpoints::differing(ours, merged);
    let mut removals: Vec<String> = changed
        .iter()
        .filter(|path| !merged.contains_key(*path))
        .cloned()
        .collect();
    removals.sort_by(|a, b| {
        let depth = |path: &str| path.matches('/').count();
        depth(b.as_str())
            .cmp(&depth(a.as_str()))
            .then_with(|| a.cmp(b))
    });
    let removed: BTreeSet<&str> = removals.iter().map(String::as_str).collect();
    let mut writes = Vec::new();
    let mut in_the_way = Vec::new();
    for path in &changed {
        let Some(entry) = merged.get(path) else {
            continue;
        };
        writes.push((path.clone(), entry.clone()));
        if ours.contains_key(path) {
            continue;
        }
        if blocked(path, &removed, &probe) {
            in_the_way.push(path.clone());
        }
    }
    Steps {
        removals,
        writes,
        in_the_way,
    }
}

/// Whether something the merge does not remove stands at `path` (a new file of the merge) or at
/// a folder on its way.
fn blocked(path: &str, removed: &BTreeSet<&str>, probe: &impl Fn(&str) -> Found) -> bool {
    let mut at = 0;
    while let Some(slash) = path[at..].find('/') {
        let folder = &path[..at + slash];
        match probe(folder) {
            Found::Nothing => return false,
            Found::File(real) if !removed.contains(real.as_str()) => return true,
            Found::File(_) | Found::Folder(_) => {}
        }
        at += slash + 1;
    }
    match probe(path) {
        Found::Nothing => false,
        Found::File(real) => !removed.contains(real.as_str()),
        Found::Folder(inside) => inside.iter().any(|file| !removed.contains(file.as_str())),
    }
}

/// Each folder's names, read once per merge and only when a path the merge writes is found on
/// disk (to learn how the disk spells it).
#[derive(Default)]
struct Listings(RefCell<HashMap<PathBuf, Option<Rc<BTreeSet<String>>>>>);

impl Listings {
    /// The names in `folder`, or `None` when it cannot be read.
    fn names(&self, folder: &Path) -> Option<Rc<BTreeSet<String>>> {
        self.0
            .borrow_mut()
            .entry(folder.to_path_buf())
            .or_insert_with(|| {
                let entries = std::fs::read_dir(folder).ok()?;
                Some(Rc::new(
                    entries
                        .flatten()
                        .map(|entry| entry.file_name().to_string_lossy().into_owned())
                        .collect(),
                ))
            })
            .clone()
    }
}

/// What stands on disk at `path` in the working tree at `top`, links not followed.
fn probe(top: &Path, path: &str, listings: &Listings) -> Found {
    let full = top.join(path);
    let Ok(meta) = std::fs::symlink_metadata(&full) else {
        return Found::Nothing;
    };
    let real = spelled(top, path, listings).unwrap_or_else(|| path.to_string());
    if meta.is_dir() {
        let mut inside = Vec::new();
        files_under(&full, &real, &mut inside);
        Found::Folder(inside)
    } else {
        Found::File(real)
    }
}

/// `path` as the disk spells it: each part's own name in its folder, or, on a case-insensitive
/// disk, the name that differs from it only in case (looked for only when the exact name is
/// missing).
fn spelled(top: &Path, path: &str, listings: &Listings) -> Option<String> {
    let mut at = top.to_path_buf();
    let mut parts = Vec::new();
    for part in path.split('/') {
        let names = listings.names(&at)?;
        let name = if names.contains(part) {
            part.to_string()
        } else {
            let folded = part.to_lowercase();
            names
                .iter()
                .find(|name| name.to_lowercase() == folded)?
                .clone()
        };
        at.push(&name);
        parts.push(name);
    }
    Some(parts.join("/"))
}

/// Every file and link under the folder `full` (named `relative`), folders not listed.
fn files_under(full: &Path, relative: &str, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(full) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let inner = format!("{relative}/{name}");
        match std::fs::symlink_metadata(entry.path()) {
            Ok(meta) if meta.is_dir() => files_under(&entry.path(), &inner, out),
            _ => out.push(inner),
        }
    }
}

/// The changes from `ours` to the merged tree in the working tree at `top`, ordered, with what
/// stands in their way on disk. Reads the disk; writes nothing.
pub(crate) fn steps(top: &Path, ours: &Files, merged_tree: &str) -> Result<Steps, String> {
    let merged = checkpoints::commit_files(top, merged_tree)?;
    let listings = Listings::default();
    Ok(order(ours, &merged, |path| probe(top, path, &listings)))
}

/// One working tree's merge, checked against the disk and ready to write.
#[derive(Debug)]
pub(crate) struct Checked {
    top: PathBuf,
    steps: Steps,
}

impl Checked {
    /// Whether the merge writes nothing here.
    pub(crate) fn is_empty(&self) -> bool {
        self.steps.removals.is_empty() && self.steps.writes.is_empty()
    }
}

/// Checks the merge of one working tree before anything is written: every file it is about to
/// change is read again and must be as `ours` has it (it did not change while the merge was
/// worked out), and nothing `ours` lacks may stand where it writes. Writes nothing; an error
/// says which files are in the way.
pub(crate) fn check(top: &Path, ours: &Files, merged_tree: &str) -> Result<Checked, String> {
    let steps = steps(top, ours, merged_tree)?;
    let paths = steps.paths();
    if !paths.is_empty() {
        let now = checkpoints::working_files(top, &mut HashCache::default())?;
        let moved: Vec<&str> = paths
            .iter()
            .filter(|path| now.get(*path) != ours.get(*path))
            .map(String::as_str)
            .collect();
        if !moved.is_empty() {
            return Err(format!(
                "{} changed while the merge was worked out; try again",
                moved.join(", ")
            ));
        }
    }
    if !steps.in_the_way.is_empty() {
        return Err(format!(
            "{} would be written over a file git does not see here (an ignored file)",
            steps.in_the_way.join(", ")
        ));
    }
    Ok(Checked {
        top: top.to_path_buf(),
        steps,
    })
}

/// Writes a checked merge into its working tree: every removal first, the deepest paths first,
/// then every write. Returns the paths changed; an error names each file that could not be
/// written (the others are written).
pub(crate) fn write(checked: &Checked) -> Result<Vec<String>, String> {
    let top = &checked.top;
    let mut errors = Vec::new();
    for path in &checked.steps.removals {
        // A file already gone (its folder was removed with another) is done.
        if std::fs::symlink_metadata(top.join(path)).is_err() {
            continue;
        }
        if let Err(error) = checkpoints::remove_file(top, path) {
            errors.push(error);
        }
    }
    for (path, entry) in &checked.steps.writes {
        if let Err(error) = checkpoints::write_file(top, path, entry) {
            errors.push(error);
        }
    }
    if errors.is_empty() {
        Ok(checked.steps.paths())
    } else {
        Err(format!(
            "some merged files could not be written: {}",
            errors.join("; ")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::process::Command;

    fn git(dir: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args([
                "-c",
                "user.email=t@example.com",
                "-c",
                "user.name=t",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .expect("git runs");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    /// Checks and writes a merge, as `session.merge` does for each repository.
    fn apply(top: &Path, ours: &Files, tree: &str) -> Result<Vec<String>, String> {
        write(&check(top, ours, tree)?)
    }

    /// Merges `theirs` (the tree changed by `branch`) into `ours` (the tree changed by `source`)
    /// from the files as `repo` left them, in the one working tree: each side is made by
    /// changing the base and snapshotting it, then the tree is put back to `ours`.
    fn merged(
        dir: &tempfile::TempDir,
        top: &Path,
        branch: impl FnOnce(&Path),
        source: impl FnOnce(&Path),
    ) -> (Snapshot, String) {
        let index = dir.path().join("merge-index.tmp");
        let base = snapshot(top, &index).unwrap();
        branch(top);
        let theirs = snapshot(top, &index).unwrap();
        checkpoints::restore(top, &base.files, &mut HashCache::default()).unwrap();
        source(top);
        let ours = snapshot(top, &index).unwrap();
        let outcome = three_way(top, &base.commit, &ours.commit, &theirs.commit).unwrap();
        let Outcome::Clean { tree, .. } = outcome else {
            panic!("{outcome:?}");
        };
        (ours, tree)
    }

    fn entry(sha: &str) -> Entry {
        Entry {
            mode: "100644".into(),
            sha: sha.into(),
        }
    }

    fn repo() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let top = safe_git::plain(&dir.path().canonicalize().unwrap());
        git(&top, &["init", "-q", "-b", "main"]);
        for name in ["a.txt", "b.txt", "c.txt"] {
            std::fs::write(top.join(name), format!("{name} base\n")).unwrap();
        }
        git(&top, &["add", "."]);
        git(&top, &["commit", "-q", "-m", "init"]);
        (dir, top)
    }

    #[test]
    fn the_git_version_is_read_from_its_own_output() {
        assert!(version_at_least("git version 2.43.0.windows.1", 40));
        assert!(version_at_least("git version 2.40.0", 40));
        assert!(version_at_least("git version 3.0.1", 40));
        assert!(!version_at_least("git version 2.34.1", 40));
        assert!(!version_at_least("git version 1.9.0", 40));
        assert!(!version_at_least("something else", 40));
    }

    #[test]
    fn disjoint_edits_merge_and_only_the_other_sides_files_are_written() {
        let (dir, top) = repo();
        let index = dir.path().join("merge-index.tmp");
        let base = snapshot(&top, &index).unwrap();
        // The other side: edits a.txt, adds new.txt, deletes c.txt (on a worktree-less copy of
        // the same objects, made by changing this tree and snapshotting it).
        std::fs::write(top.join("a.txt"), "a theirs\n").unwrap();
        std::fs::write(top.join("new.txt"), "new\n").unwrap();
        std::fs::remove_file(top.join("c.txt")).unwrap();
        let theirs = snapshot(&top, &index).unwrap();
        // Back to the base, plus this side's own edit and an uncommitted one.
        checkpoints::restore(&top, &base.files, &mut HashCache::default()).unwrap();
        std::fs::write(top.join("b.txt"), "b ours\n").unwrap();
        let ours = snapshot(&top, &index).unwrap();

        let outcome = three_way(&top, &base.commit, &ours.commit, &theirs.commit).unwrap();
        let Outcome::Clean { tree, changed, .. } = outcome else {
            panic!("{outcome:?}");
        };
        assert_eq!(changed, ["a.txt", "c.txt", "new.txt"]);
        let written = apply(&top, &ours.files, &tree).unwrap();
        assert_eq!(written, changed);
        assert_eq!(
            std::fs::read_to_string(top.join("a.txt")).unwrap(),
            "a theirs\n"
        );
        assert_eq!(
            std::fs::read_to_string(top.join("b.txt")).unwrap(),
            "b ours\n"
        );
        assert_eq!(
            std::fs::read_to_string(top.join("new.txt")).unwrap(),
            "new\n"
        );
        assert!(!top.join("c.txt").exists());
    }

    #[test]
    fn overlapping_edits_are_a_conflict_and_apply_refuses_files_that_moved() {
        let (dir, top) = repo();
        let index = dir.path().join("merge-index.tmp");
        let base = snapshot(&top, &index).unwrap();
        std::fs::write(top.join("a.txt"), "a theirs\n").unwrap();
        let theirs = snapshot(&top, &index).unwrap();
        checkpoints::restore(&top, &base.files, &mut HashCache::default()).unwrap();
        std::fs::write(top.join("a.txt"), "a ours\n").unwrap();
        let ours = snapshot(&top, &index).unwrap();
        let outcome = three_way(&top, &base.commit, &ours.commit, &theirs.commit).unwrap();
        assert_eq!(outcome, Outcome::Conflicts(vec!["a.txt".to_string()]));

        // A clean merge whose file changed after it was worked out is not applied.
        let theirs_only = three_way(&top, &base.commit, &base.commit, &theirs.commit).unwrap();
        let Outcome::Clean { tree, .. } = theirs_only else {
            panic!("{theirs_only:?}");
        };
        let before_edit = checkpoints::working_files(&top, &mut HashCache::default()).unwrap();
        std::fs::write(top.join("a.txt"), "edited meanwhile\n").unwrap();
        let error = check(&top, &before_edit, &tree).unwrap_err();
        assert!(error.contains("a.txt"), "{error}");
        assert_eq!(
            std::fs::read_to_string(top.join("a.txt")).unwrap(),
            "edited meanwhile\n"
        );
    }

    #[test]
    fn a_base_ref_is_kept_and_forgotten() {
        let (dir, top) = repo();
        let files = checkpoints::working_files(&top, &mut HashCache::default()).unwrap();
        let commit = keep_base(&top, "s1", 0, &files, &dir.path().join("i.tmp")).unwrap();
        assert_eq!(git(&top, &["rev-parse", &base_ref("s1", 0)]), commit);
        forget_base(&top, "s1");
        assert!(
            git(&top, &["for-each-ref", BRANCH_REFS]).is_empty(),
            "the ref is gone"
        );
    }

    #[test]
    fn removals_come_first_the_deepest_first_then_writes() {
        let ours: Files = [
            ("dir/a.txt", "1"),
            ("dir/sub/b.txt", "2"),
            ("keep.txt", "3"),
            ("old.txt", "4"),
        ]
        .into_iter()
        .map(|(path, sha)| (path.to_string(), entry(sha)))
        .collect();
        let merged: Files = [("dir", "5"), ("keep.txt", "6"), ("new.txt", "7")]
            .into_iter()
            .map(|(path, sha)| (path.to_string(), entry(sha)))
            .collect();
        let steps = order(&ours, &merged, |_| Found::Nothing);
        assert_eq!(steps.removals, ["dir/sub/b.txt", "dir/a.txt", "old.txt"]);
        let writes: Vec<&str> = steps.writes.iter().map(|(path, _)| path.as_str()).collect();
        assert_eq!(writes, ["dir", "keep.txt", "new.txt"]);
        assert!(steps.in_the_way.is_empty());
    }

    /// A case-insensitive disk, simulated: paths are found whatever their case, and keep the
    /// spelling they were written with.
    #[derive(Default)]
    struct CaseBlindDisk(BTreeMap<String, String>);

    impl CaseBlindDisk {
        fn probe(&self, path: &str) -> Found {
            let key = path.to_lowercase();
            if let Some(real) = self.0.get(&key) {
                return Found::File(real.clone());
            }
            let inside: Vec<String> = self
                .0
                .iter()
                .filter(|(file, _)| file.starts_with(&format!("{key}/")))
                .map(|(_, real)| real.clone())
                .collect();
            if inside.is_empty() {
                Found::Nothing
            } else {
                Found::Folder(inside)
            }
        }

        fn run(&mut self, steps: &Steps) {
            for path in &steps.removals {
                self.0.remove(&path.to_lowercase());
            }
            for (path, _) in &steps.writes {
                self.0.insert(path.to_lowercase(), path.clone());
            }
        }
    }

    #[test]
    fn a_case_only_rename_on_a_case_insensitive_disk_keeps_the_file() {
        let ours: Files = [("Readme.md".to_string(), entry("1"))].into();
        let merged: Files = [("README.md".to_string(), entry("1"))].into();
        let mut disk = CaseBlindDisk::default();
        disk.0.insert("readme.md".into(), "Readme.md".into());
        let steps = order(&ours, &merged, |path| disk.probe(path));
        assert!(
            steps.in_the_way.is_empty(),
            "the old name is not in the way: {steps:?}"
        );
        disk.run(&steps);
        assert_eq!(
            disk.0.get("readme.md").map(String::as_str),
            Some("README.md"),
            "the file survives under its new name"
        );
    }

    #[test]
    fn a_case_only_rename_on_this_disk_keeps_the_file() {
        let (dir, top) = repo();
        std::fs::write(top.join("Readme.md"), "read me\n").unwrap();
        git(&top, &["add", "."]);
        git(&top, &["commit", "-q", "-m", "readme"]);
        let index = dir.path().join("merge-index.tmp");
        let ours = snapshot(&top, &index).unwrap();
        // The other side renamed the file in case only; made from the files, since a
        // case-insensitive disk cannot hold both names to snapshot.
        let mut renamed = ours.files.clone();
        let readme = renamed.remove("Readme.md").unwrap();
        renamed.insert("README.md".into(), readme);
        let tree = checkpoints::write_tree(&top, &renamed, &index).unwrap();
        let theirs = checkpoints::commit_tree(&top, &tree, None, "renamed").unwrap();
        let outcome = three_way(&top, &ours.commit, &ours.commit, &theirs).unwrap();
        let Outcome::Clean { tree, .. } = outcome else {
            panic!("{outcome:?}");
        };
        let written = apply(&top, &ours.files, &tree).unwrap();
        assert_eq!(written, ["README.md", "Readme.md"]);
        let names: Vec<String> = std::fs::read_dir(&top)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.eq_ignore_ascii_case("readme.md"))
            .collect();
        assert_eq!(names, ["README.md"]);
        assert_eq!(
            std::fs::read_to_string(top.join("README.md")).unwrap(),
            "read me\n"
        );
    }

    #[test]
    fn a_folder_replaced_by_a_file_and_a_file_by_a_folder() {
        let (dir, top) = repo();
        std::fs::create_dir_all(top.join("dir/sub")).unwrap();
        std::fs::write(top.join("dir/a.txt"), "a\n").unwrap();
        std::fs::write(top.join("dir/sub/b.txt"), "b\n").unwrap();
        git(&top, &["add", "."]);
        git(&top, &["commit", "-q", "-m", "dir"]);
        let (ours, tree) = merged(
            &dir,
            &top,
            |top| {
                std::fs::remove_dir_all(top.join("dir")).unwrap();
                std::fs::write(top.join("dir"), "now a file\n").unwrap();
                std::fs::remove_file(top.join("a.txt")).unwrap();
                std::fs::create_dir(top.join("a.txt")).unwrap();
                std::fs::write(top.join("a.txt/inner.txt"), "now a folder\n").unwrap();
            },
            |_| {},
        );
        apply(&top, &ours.files, &tree).unwrap();
        assert_eq!(
            std::fs::read_to_string(top.join("dir")).unwrap(),
            "now a file\n"
        );
        assert_eq!(
            std::fs::read_to_string(top.join("a.txt/inner.txt")).unwrap(),
            "now a folder\n"
        );
    }

    #[test]
    fn an_ignored_file_where_the_merge_writes_is_in_the_way_and_kept() {
        let (dir, top) = repo();
        let (ours, tree) = merged(
            &dir,
            &top,
            |top| std::fs::write(top.join("gen.txt"), "the branch's\n").unwrap(),
            |top| {
                // The source ignores the file and has its own copy, which no snapshot sees.
                let exclude = top.join(".git/info/exclude");
                std::fs::create_dir_all(exclude.parent().unwrap()).unwrap();
                std::fs::write(exclude, "gen.txt\n").unwrap();
                std::fs::write(top.join("gen.txt"), "the source's own\n").unwrap();
            },
        );
        assert!(!ours.files.contains_key("gen.txt"), "the file is ignored");
        let found = steps(&top, &ours.files, &tree).unwrap();
        assert_eq!(found.in_the_way, ["gen.txt"]);
        let error = check(&top, &ours.files, &tree).unwrap_err();
        assert!(error.contains("gen.txt"), "{error}");
        assert_eq!(
            std::fs::read_to_string(top.join("gen.txt")).unwrap(),
            "the source's own\n"
        );
    }

    #[test]
    fn a_moved_submodule_pointer_is_listed_apart_from_the_files() {
        let before: Files = [
            ("a.txt".to_string(), entry("1")),
            (
                "vendor/lib".to_string(),
                Entry {
                    mode: SUBMODULE.into(),
                    sha: "c1".into(),
                },
            ),
        ]
        .into();
        let mut after = before.clone();
        after.insert(
            "vendor/lib".into(),
            Entry {
                mode: SUBMODULE.into(),
                sha: "c2".into(),
            },
        );
        after.insert("a.txt".into(), entry("2"));
        assert_eq!(submodules(&before, &after), ["vendor/lib"]);
        assert_eq!(checkpoints::differing(&before, &after), ["a.txt"]);
    }

    #[test]
    fn uncommitted_changes_are_edits_staged_changes_and_untracked_files_never_ignored_ones() {
        let (_dir, top) = repo();
        assert!(uncommitted(&top).unwrap().is_empty(), "a clean tree");
        std::fs::write(top.join("a.txt"), "edited\n").unwrap();
        std::fs::write(top.join("b.txt"), "staged\n").unwrap();
        git(&top, &["add", "b.txt"]);
        std::fs::create_dir_all(top.join("sub")).unwrap();
        std::fs::write(top.join("sub/new.txt"), "untracked\n").unwrap();
        std::fs::create_dir_all(top.join(".git/info")).unwrap();
        std::fs::write(top.join(".git/info/exclude"), "ignored.txt\n").unwrap();
        std::fs::write(top.join("ignored.txt"), "ignored\n").unwrap();
        assert_eq!(
            uncommitted(&top).unwrap(),
            ["a.txt", "b.txt", "sub/new.txt"]
        );
        git(&top, &["add", "-A"]);
        git(&top, &["commit", "-q", "-m", "work"]);
        assert!(uncommitted(&top).unwrap().is_empty(), "committed");
    }

    #[test]
    fn a_file_checked_out_with_crlf_and_written_back_with_lf_is_not_uncommitted() {
        let (_dir, top) = repo();
        git(&top, &["config", "core.autocrlf", "true"]);
        std::fs::remove_file(top.join("a.txt")).unwrap();
        git(&top, &["checkout", "--", "a.txt"]);
        assert_eq!(std::fs::read(top.join("a.txt")).unwrap(), b"a.txt base\r\n");
        // Its size now differs from the index's record; its content does not.
        std::fs::write(top.join("a.txt"), "a.txt base\n").unwrap();
        assert!(uncommitted(&top).unwrap().is_empty());
        std::fs::write(top.join("a.txt"), "edited\n").unwrap();
        assert_eq!(uncommitted(&top).unwrap(), ["a.txt"]);
    }

    #[test]
    fn a_tree_checked_out_with_crlf_merges_a_commit_as_git_would_commit_it() {
        let (dir, top) = repo();
        let index = dir.path().join("merge-index.tmp");
        let base = git(&top, &["rev-parse", "HEAD"]);
        // The other side changes a.txt in a commit.
        std::fs::write(top.join("a.txt"), "a moved on\n").unwrap();
        git(&top, &["commit", "-q", "-am", "moved on"]);
        let theirs = git(&top, &["rev-parse", "HEAD"]);
        git(&top, &["reset", "-q", "--hard", &base]);
        // This side is HEAD, checked out with CRLF: its bytes are not HEAD's blobs.
        git(&top, &["config", "core.autocrlf", "true"]);
        for name in ["a.txt", "b.txt"] {
            std::fs::remove_file(top.join(name)).unwrap();
        }
        git(&top, &["checkout", "--", "a.txt", "b.txt"]);
        assert_eq!(std::fs::read(top.join("a.txt")).unwrap(), b"a.txt base\r\n");
        let ours = snapshot(&top, &index).unwrap();
        assert!(matches!(
            three_way(&top, &base, &ours.commit, &theirs).unwrap(),
            Outcome::Conflicts(_)
        ));

        let committed = as_committed(&top, &ours, &index).unwrap();
        assert_eq!(
            committed.files,
            checkpoints::commit_files(&top, &base).unwrap()
        );
        let Outcome::Clean { tree, changed, .. } =
            three_way(&top, &base, &committed.commit, &theirs).unwrap()
        else {
            panic!("a clean merge");
        };
        assert_eq!(changed, ["a.txt"]);
        // Only the merge's own change is written; b.txt keeps its CRLF.
        let merged = checkpoints::commit_files(&top, &tree).unwrap();
        let target = onto_disk(&ours.files, &committed.files, &merged);
        assert_eq!(checkpoints::differing(&ours.files, &target), ["a.txt"]);
        let tree = checkpoints::write_tree(&top, &target, &index).unwrap();
        assert_eq!(apply(&top, &ours.files, &tree).unwrap(), ["a.txt"]);
        assert_eq!(std::fs::read(top.join("a.txt")).unwrap(), b"a moved on\n");
        assert_eq!(std::fs::read(top.join("b.txt")).unwrap(), b"b.txt base\r\n");
    }

    #[test]
    fn a_staged_submodule_bump_is_a_difference_and_is_not_hashed() {
        let (dir, top) = repo();
        let index = dir.path().join("merge-index.tmp");
        let one = git(&top, &["rev-parse", "HEAD"]);
        // A submodule's folder on disk: hashing its path would fail.
        std::fs::create_dir_all(top.join("sub")).unwrap();
        std::fs::write(top.join("sub/x.txt"), "x\n").unwrap();
        let link = |commit: &str| format!("160000,{commit},sub");
        git(&top, &["update-index", "--add", "--cacheinfo", &link(&one)]);
        git(&top, &["commit", "-q", "-m", "sub"]);
        let two = git(&top, &["rev-parse", "HEAD"]);
        git(&top, &["update-index", "--cacheinfo", &link(&two)]);

        let ours = snapshot(&top, &index).unwrap();
        assert_eq!(ours.files["sub"].sha, two);
        assert_eq!(differs_from_head(&top, &ours.files).unwrap(), ["sub"]);
        let committed = as_committed(&top, &ours, &index).unwrap();
        assert_eq!(committed.files, ours.files);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_pointed_elsewhere_is_a_difference_and_is_not_hashed() {
        let (dir, top) = repo();
        let index = dir.path().join("merge-index.tmp");
        std::os::unix::fs::symlink("a.txt", top.join("l")).unwrap();
        git(&top, &["add", "l"]);
        git(&top, &["commit", "-q", "-m", "link"]);
        // Now to a folder: hashing the path would follow the link and fail.
        std::fs::create_dir_all(top.join("d")).unwrap();
        std::fs::write(top.join("d/x.txt"), "x\n").unwrap();
        std::fs::remove_file(top.join("l")).unwrap();
        std::os::unix::fs::symlink("d", top.join("l")).unwrap();

        let ours = snapshot(&top, &index).unwrap();
        assert!(
            differs_from_head(&top, &ours.files)
                .unwrap()
                .contains(&"l".to_string())
        );
        let committed = as_committed(&top, &ours, &index).unwrap();
        assert_eq!(committed.files["l"], ours.files["l"]);
    }

    #[test]
    fn a_file_a_filter_cleans_is_merged_as_it_is_on_disk() {
        let (dir, top) = repo();
        let index = dir.path().join("merge-index.tmp");
        // As git-lfs marks its files. A filter no config defines (git-lfs would turn the file
        // into a pointer here, which differs anyway) leaves only the line endings converted.
        std::fs::write(top.join(".gitattributes"), "a.txt filter=unconfigured\n").unwrap();
        git(&top, &["add", ".gitattributes"]);
        git(&top, &["commit", "-q", "-m", "attributes"]);
        let head = checkpoints::commit_files(&top, "HEAD").unwrap();
        git(&top, &["config", "core.autocrlf", "true"]);
        for name in ["a.txt", "b.txt"] {
            std::fs::remove_file(top.join(name)).unwrap();
        }
        git(&top, &["checkout", "--", "a.txt", "b.txt"]);
        assert_eq!(std::fs::read(top.join("b.txt")).unwrap(), b"b.txt base\r\n");

        let ours = snapshot(&top, &index).unwrap();
        let committed = as_committed(&top, &ours, &index).unwrap();
        assert_eq!(committed.files["b.txt"], head["b.txt"], "converted back");
        assert_eq!(
            committed.files["a.txt"], ours.files["a.txt"],
            "kept as on disk"
        );
        assert_ne!(committed.files["a.txt"], head["a.txt"]);
    }
}
