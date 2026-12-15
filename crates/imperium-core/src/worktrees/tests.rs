use super::clean::belongs_to;
use super::clean::holds_work;
use super::create::made_worktrees;
use super::disk::FIGURE_LIFE;
use super::disk::Figure;
use super::disk::WALK_LIMIT;
use super::disk::figures;
use super::disk::walk_bytes;
use super::layout::folder_name;
use super::*;

fn run(dir: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A repository with one commit, and its top folder.
fn repo() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let top = PathBuf::from(plain(&dir.path().canonicalize().unwrap()));
    run(&top, &["init", "-q"]);
    run(&top, &["config", "core.autocrlf", "false"]);
    std::fs::write(top.join("a.txt"), "a\n").unwrap();
    run(&top, &["add", "-A"]);
    run(&top, &["commit", "-q", "-m", "init"]);
    (dir, top)
}

#[test]
fn a_custom_template_is_rooted_at_its_fixed_start() {
    assert_eq!(
        custom_root("/trees/{repo}/{branch}"),
        Some(PathBuf::from("/trees"))
    );
    assert_eq!(custom_root("/a/b/{session}"), Some(PathBuf::from("/a/b")));
    // No folder of its own to count worktrees in.
    assert_eq!(custom_root("/{repo}"), None);
    assert_eq!(custom_root("{repo}"), None);
}

#[test]
fn folders_are_compared_as_normalised_text() {
    assert!(within("/a/b", "/a/b"));
    assert!(within("/a/b/c", "/a/b"));
    assert!(!within("/a/bc", "/a/b"));
    let base = tempfile::tempdir().unwrap();
    let plain_spelling = normalised(&base.path().join("x"));
    // `..` and a trailing slash name the same folder, and a folder that is not there yet
    // is resolved through the part that is.
    std::fs::create_dir(base.path().join("y")).unwrap();
    let odd = format!("{}/y/../x/", base.path().display());
    assert_eq!(normalised(Path::new(&odd)), plain_spelling);
    assert!(!plain_spelling.contains('\\'));
    if cfg!(windows) {
        assert_eq!(plain_spelling, plain_spelling.to_lowercase());
    }
}

#[test]
fn the_limits_count_the_worktrees_the_daemon_made_whatever_their_branches_are_called() {
    let (_keep, top) = repo();
    let layout = Layout::legacy(None);
    let (_, records) = create(&[plain(&top)], "feature/x", &layout).unwrap();
    assert_eq!(records.len(), 1);
    // One the user made by hand on a branch with the daemon's prefix is not counted.
    let outside = tempfile::tempdir().unwrap();
    let theirs = outside.path().join("theirs");
    run(
        &top,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "imperium/by-hand",
            "--",
            &plain(&theirs),
        ],
    );
    let made = made_worktrees(&top, &layout);
    assert_eq!(made.len(), 1, "{made:?}");
    assert!(
        normalised(&made[0]).ends_with("/.worktrees/feature-x"),
        "{made:?}"
    );
    // One a session records is.
    let mut recorded = layout.clone();
    recorded.recorded = vec![plain(&theirs)];
    assert_eq!(made_worktrees(&top, &recorded).len(), 2);
}

#[test]
fn a_custom_folder_inside_the_repository_is_refused_before_anything_is_made() {
    let (_keep, top) = repo();
    let inside = format!("{}/trees/{{branch}}", plain(&top));
    let layout = Layout {
        place: Place::Custom(inside),
        ..Layout::legacy(None)
    };
    let refused = create(&[plain(&top)], "imperium/x", &layout).unwrap_err();
    assert!(refused.contains("inside the repository"), "{refused}");
    assert!(!top.join("trees").exists(), "no folder was made");
}

/// A plain folder (no placeholders) is resolved as `<folder>/{repo}/{branch}` by the one
/// resolver, and the inside-the-repository refusal applies to it as to a template.
#[test]
fn a_plain_custom_folder_resolves_with_repo_and_branch_and_is_refused_inside_the_repository() {
    let (_keep, top) = repo();
    let data = tempfile::tempdir().unwrap();
    let settings = |folder: &str| {
        let toml = format!("[worktrees]\nlocation = 'custom'\ncustom_path = '{folder}'");
        imperium_config::Config::from_layers([
            imperium_config::Layer::defaults(),
            imperium_config::Layer::new(
                imperium_config::Source::User("u".into()),
                toml.parse().unwrap(),
            ),
        ])
        .settings()
        .unwrap()
    };
    let outside = tempfile::tempdir().unwrap();
    let layout = Layout::from_settings(&settings(&plain(outside.path())), None, data.path(), "s");
    let name = top.file_name().unwrap().to_string_lossy().into_owned();
    let target = layout.target(&top, "imperium/x").unwrap();
    assert_eq!(
        normalised(&target),
        normalised(&outside.path().join(&name).join(folder_name("imperium/x")))
    );

    let inside = Layout::from_settings(
        &settings(&format!("{}/trees", plain(&top))),
        None,
        data.path(),
        "s",
    );
    let refused = create(&[plain(&top)], "imperium/x", &inside).unwrap_err();
    assert!(refused.contains("inside the repository"), "{refused}");
    assert!(!top.join("trees").exists(), "no folder was made");
}

#[test]
fn a_checked_out_submodule_is_work_and_an_unregistered_folder_is_never_asked() {
    let (_keep, top) = repo();
    // A gitlink is all `git ls-files` needs to list a submodule.
    let head = git(&top, &["rev-parse", "HEAD"]).unwrap();
    run(
        &top,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{head},sub"),
        ],
    );
    run(&top, &["commit", "-q", "-m", "sub"]);
    let (_, records) = create(&[plain(&top)], "imperium/t", &Layout::legacy(None)).unwrap();
    let root = PathBuf::from(registered_root(&top, Path::new(&records[0].path)).unwrap());
    assert!(
        !holds_work(&records[0], &root),
        "a clean worktree holds none"
    );
    // What is inside a submodule does not show in `git status`.
    std::fs::create_dir_all(root.join("sub")).unwrap();
    std::fs::write(root.join("sub").join("x.txt"), "x\n").unwrap();
    assert!(holds_work(&records[0], &root));
    let cleaned = remove_unless_unmerged(&records, true);
    assert_eq!(cleaned.kept.len(), 1, "{cleaned:?}");
    assert!(cleaned.removed.is_empty());
    std::fs::remove_file(root.join("sub").join("x.txt")).unwrap();
    let cleaned = remove_unless_unmerged(&records, true);
    assert_eq!(cleaned.removed.len(), 1, "{cleaned:?}");

    // A folder the repository does not list is reported as failed, not asked about its work.
    let other = tempfile::tempdir().unwrap();
    std::fs::write(other.path().join("note.txt"), "n\n").unwrap();
    let stray = SessionWorktree {
        folder: plain(other.path()),
        path: plain(other.path()),
        branch: "imperium/stray".into(),
        repo: plain(&top),
        base: None,
    };
    let cleaned = remove_unless_unmerged(&[stray], true);
    assert!(
        cleaned.kept.is_empty() && cleaned.removed.is_empty(),
        "{cleaned:?}"
    );
    assert_eq!(cleaned.failed.len(), 1);
    assert!(other.path().join("note.txt").is_file());
}
