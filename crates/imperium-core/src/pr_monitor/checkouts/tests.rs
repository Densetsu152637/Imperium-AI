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
    let (hit, _) = checkout_of(parent.path(), "OWNER/r3", Limits::DEFAULT);
    assert_eq!(hit, Some(parent.path().join("r3")));
    assert_eq!(
        checkout_of(parent.path(), "owner/none", Limits::DEFAULT).0,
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
    let (hit, cut) = checkout_of(parent.path(), "owner/r5", few);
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
