use std::process::Command;

use super::*;

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

/// A repository `name` under `parent` whose `origin` is `owner/name`.
fn repo(parent: &Path, name: &str) -> PathBuf {
    let dir = parent.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "-q"]);
    git(
        &dir,
        &[
            "remote",
            "add",
            "origin",
            &format!("https://github.com/owner/{name}.git"),
        ],
    );
    dir
}

fn repos_of(found: &Found) -> Vec<String> {
    let mut repos: Vec<String> = found
        .checkouts
        .iter()
        .filter_map(|c| c.repo().map(str::to_string))
        .collect();
    repos.sort();
    repos
}

#[test]
fn a_parent_folder_yields_each_repository_under_it() {
    let parent = tempfile::tempdir().unwrap();
    for n in 0..5 {
        repo(parent.path(), &format!("r{n}"));
    }
    let found = walk(parent.path(), Limits::DEFAULT).unwrap();
    assert_eq!(
        repos_of(&found),
        ["owner/r0", "owner/r1", "owner/r2", "owner/r3", "owner/r4"]
    );
    assert!(!found.truncated);
    let (hit, _) = checkout_of(parent.path(), "OWNER/r3", None, Limits::DEFAULT);
    assert_eq!(hit, Some(parent.path().join("r3")));
    assert_eq!(
        checkout_of(parent.path(), "owner/none", None, Limits::DEFAULT).0,
        None
    );
}

#[test]
fn a_linked_worktree_maps_back_to_its_repository() {
    let parent = tempfile::tempdir().unwrap();
    let main = repo(parent.path(), "app");
    git(
        &main,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "x",
        ],
    );
    // A worktree root of its own, as `F:/Git-Worktrees/<repo>` is.
    let roots = tempfile::tempdir().unwrap();
    let tree = roots.path().join("app").join("feature");
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feature",
            &tree.display().to_string(),
        ],
    );
    let found = walk(roots.path(), Limits::DEFAULT).unwrap();
    assert_eq!(repos_of(&found), ["owner/app"]);
    assert_eq!(found.checkouts[0].path, tree);
}

#[test]
fn the_walk_is_bounded_and_skips_noise() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path();
    // Too deep: four folders down, past the depth of three.
    repo(&root.join("a").join("b").join("c"), "deep");
    // Inside a skipped folder, a hidden one and inside a checkout.
    repo(&root.join("node_modules"), "pkg");
    repo(&root.join("target"), "built");
    repo(&root.join(".cache"), "hidden");
    let outer = repo(root, "outer");
    repo(&outer, "inner");
    // Within the depth limit.
    repo(&root.join("a").join("b"), "ok");
    let found = walk(root, Limits::DEFAULT).unwrap();
    assert_eq!(repos_of(&found), ["owner/ok", "owner/outer"]);
    assert!(
        found.truncated,
        "the folder below the depth limit may hold more"
    );
}

#[test]
fn the_checkout_and_folder_counts_are_capped() {
    let parent = tempfile::tempdir().unwrap();
    for n in 0..6 {
        repo(parent.path(), &format!("r{n}"));
    }
    let few = Limits {
        checkouts: 3,
        ..Limits::DEFAULT
    };
    let found = walk(parent.path(), few).unwrap();
    assert_eq!(found.checkouts.len(), 3);
    assert!(found.truncated);
    let (hit, cut) = checkout_of(parent.path(), "owner/r5", None, few);
    assert_eq!(
        (hit, cut),
        (None, true),
        "a repository past the cap is not found"
    );
    let none = Limits {
        folders: 1,
        ..Limits::DEFAULT
    };
    let plain = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(plain.path().join("x").join("y")).unwrap();
    assert!(walk(plain.path(), none).unwrap().truncated);
}

#[test]
fn a_checkout_is_not_a_parent_and_a_missing_folder_is_an_error() {
    let parent = tempfile::tempdir().unwrap();
    let own = repo(parent.path(), "own");
    repo(&own, "nested");
    assert!(walk(&own, Limits::DEFAULT).unwrap().checkouts.is_empty());
    assert!(walk(&parent.path().join("missing"), Limits::DEFAULT).is_err());
}

#[cfg(unix)]
#[test]
fn a_linked_folder_is_not_walked() {
    let outside = tempfile::tempdir().unwrap();
    repo(outside.path(), "elsewhere");
    let parent = tempfile::tempdir().unwrap();
    repo(parent.path(), "own");
    std::os::unix::fs::symlink(outside.path(), parent.path().join("link")).unwrap();
    let found = walk(parent.path(), Limits::DEFAULT).unwrap();
    assert_eq!(repos_of(&found), ["owner/own"]);
}

#[cfg(windows)]
#[test]
fn a_linked_folder_is_not_walked() {
    let outside = tempfile::tempdir().unwrap();
    repo(outside.path(), "elsewhere");
    let parent = tempfile::tempdir().unwrap();
    repo(parent.path(), "own");
    // A junction needs no privilege; skip the check where `mklink` is unavailable.
    let made = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(parent.path().join("link"))
        .arg(outside.path())
        .output()
        .is_ok_and(|out| out.status.success());
    if made {
        let found = walk(parent.path(), Limits::DEFAULT).unwrap();
        assert_eq!(repos_of(&found), ["owner/own"]);
    }
}

#[test]
fn among_checkouts_of_one_repository_the_one_on_the_branch_wins() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path();
    let main = repo(root, "app");
    git(
        &main,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "x",
        ],
    );
    let tree = root.join("app-feature");
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feature",
            &tree.display().to_string(),
        ],
    );
    let on = |branch| checkout_of(root, "owner/app", branch, Limits::DEFAULT).0;
    // No preference: the first by path.
    assert_eq!(on(None), Some(main.clone()));
    assert_eq!(on(Some("feature")), Some(tree));
    // A branch no checkout is on falls back to the first.
    assert_eq!(on(Some("nothing")), Some(main));
}

#[test]
fn a_repository_cloned_after_a_walk_is_found_soon_and_limits_key_the_cache() {
    let parent = tempfile::tempdir().unwrap();
    repo(parent.path(), "first");
    assert_eq!(
        checkout_of(parent.path(), "owner/later", None, Limits::DEFAULT).0,
        None
    );
    repo(parent.path(), "later");
    std::thread::sleep(MISS_FOR + Duration::from_millis(200));
    assert!(
        checkout_of(parent.path(), "owner/later", None, Limits::DEFAULT)
            .0
            .is_some()
    );
    // Another limit is another answer: one checkout kept does not hide the others.
    let one = Limits {
        checkouts: 1,
        ..Limits::DEFAULT
    };
    assert_eq!(
        found_under(parent.path(), one, CACHE_FOR)
            .unwrap()
            .checkouts
            .len(),
        1
    );
    assert_eq!(
        found_under(parent.path(), Limits::DEFAULT, CACHE_FOR)
            .unwrap()
            .checkouts
            .len(),
        2
    );
}
