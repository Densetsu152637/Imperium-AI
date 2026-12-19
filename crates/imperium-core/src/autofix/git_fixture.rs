//! A clone of a bare origin that has a `feature` branch, for the tests that run git.

use std::path::{Path, PathBuf};

/// Runs `git -C dir args`, failing the test when it fails.
pub(super) fn run_git(dir: &Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

/// A clone of a bare origin that has a `feature` branch.
pub(super) fn clone_with_feature() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let origin = dir.path().join("origin.git");
    let clone = dir.path().join("clone");
    std::fs::create_dir_all(&origin).unwrap();
    run_git(&origin, &["init", "--bare", "-q"]);
    run_git(
        dir.path(),
        &[
            "clone",
            "-q",
            origin.to_str().unwrap(),
            clone.to_str().unwrap(),
        ],
    );
    run_git(&clone, &["config", "user.name", "Test"]);
    run_git(&clone, &["config", "user.email", "test@example.com"]);
    run_git(&clone, &["checkout", "-q", "-b", "feature"]);
    std::fs::write(clone.join("a.txt"), "a").unwrap();
    run_git(&clone, &["add", "-A"]);
    run_git(&clone, &["commit", "-q", "-m", "a"]);
    run_git(&clone, &["push", "-q", "-u", "origin", "feature"]);
    // Forget what the push recorded, so a fetch is what makes the remote branch known.
    run_git(&clone, &["update-ref", "-d", "refs/remotes/origin/feature"]);
    (dir, clone)
}

/// The commit `feature` is at, in the clone and so on the origin it was pushed to.
pub(super) fn feature_head(clone: &Path) -> String {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(clone)
        .args(["rev-parse", "feature"])
        .output()
        .unwrap();
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// Whether the clone knows `origin/feature` (a fetch is what makes it known).
pub(super) fn remote_branch_known(clone: &Path) -> bool {
    std::process::Command::new("git")
        .arg("-C")
        .arg(clone)
        .args(["rev-parse", "--verify", "-q", "refs/remotes/origin/feature"])
        .status()
        .unwrap()
        .success()
}
