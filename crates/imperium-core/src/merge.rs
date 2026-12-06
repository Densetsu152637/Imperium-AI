//! Three-way merging of two working trees' files, in git objects.
//!
//! The merge never touches a repository's index, HEAD or branches, and runs nothing a
//! repository's config names (everything goes through [`crate::safe_git`]). Each side is
//! snapshotted the way a checkpoint is (every file git would see, hashed as it is, into a tree
//! of the daemon's own temporary index, then a commit on no branch), and `git merge-tree
//! --write-tree --merge-base=<base>` merges the three commits in memory. Only a clean answer is
//! applied, file by file, and only after every file about to change is read again and found as
//! it was when the merge was worked out. Conflict markers are never written.
//!
//! This module knows tops and commits, not sessions: `session.merge` (`state/merge.rs`) and the
//! worktrees pane use it.

use std::collections::BTreeSet;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::checkpoints::{self, Files, HashCache};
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
    /// The merged tree, and the files it changes from `ours`.
    Clean { tree: String, changed: Vec<String> },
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

/// Writes the merged tree's changes into the working tree at `top`: every file that differs
/// from `ours` (the files the merge was worked out from) is written, or removed when the merge
/// deletes it, and the paths are returned. Before the first write each of those files is read
/// again; if any is not as `ours` has it (it changed while the merge was worked out), nothing
/// is written. Submodules are left alone.
pub(crate) fn apply(top: &Path, ours: &Files, merged_tree: &str) -> Result<Vec<String>, String> {
    let merged = checkpoints::commit_files(top, merged_tree)?;
    let changed = checkpoints::differing(ours, &merged);
    if changed.is_empty() {
        return Ok(changed);
    }
    let now = checkpoints::working_files(top, &mut HashCache::default())?;
    let moved: Vec<&str> = changed
        .iter()
        .filter(|path| now.get(*path) != ours.get(*path))
        .map(String::as_str)
        .collect();
    if !moved.is_empty() {
        return Err(format!(
            "nothing was merged: {} changed while the merge was worked out; try again",
            moved.join(", ")
        ));
    }
    let mut errors = Vec::new();
    for path in &changed {
        let done = match merged.get(path) {
            Some(entry) => checkpoints::write_file(top, path, entry),
            None => checkpoints::remove_file(top, path),
        };
        if let Err(error) = done {
            errors.push(error);
        }
    }
    if errors.is_empty() {
        Ok(changed)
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
    use std::path::PathBuf;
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
        let Outcome::Clean { tree, changed } = outcome else {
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
        let error = apply(&top, &before_edit, &tree).unwrap_err();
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
}
