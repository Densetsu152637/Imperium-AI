//! A session whose folder is a parent of many repositories: the pull request's checkout, not the
//! parent, is where the wake, the ledger and the prompt point.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::DaemonState;

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

fn repo(parent: &Path, name: &str) -> PathBuf {
    let dir = parent.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "-q"]);
    let url = format!("https://github.com/owner/{name}.git");
    git(&dir, &["remote", "add", "origin", &url]);
    dir
}

/// Whether two spellings name one folder: Windows reports a temp folder by its 8.3 short name
/// (`RUNNER~1`) or its long name, and the OS resolves both to the same canonical path.
fn same_folder(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

#[test]
fn two_spellings_of_one_folder_are_the_same_folder() {
    let folder = tempfile::tempdir().unwrap();
    // A redundant component spells the folder differently, as an 8.3 short name does on
    // Windows; a raw comparison tells the spellings apart, the canonical one does not.
    std::fs::create_dir_all(folder.path().join("sub")).unwrap();
    let spelled = folder.path().join("sub").join("..");
    assert_ne!(spelled, folder.path());
    assert!(same_folder(&spelled, folder.path()));
    assert!(!same_folder(&folder.path().join("sub"), folder.path()));
}

fn daemon() -> (std::sync::Arc<DaemonState>, tempfile::TempDir) {
    let settings = imperium_config::Config::from_layers([
        imperium_config::Layer::defaults(),
        imperium_config::Layer::new(
            imperium_config::Source::User("test".into()),
            "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"http://127.0.0.1:9/v1\"\n[workflow]\nenabled = false\n"
                .parse()
                .unwrap(),
        ),
    ])
    .settings()
    .unwrap();
    let home = tempfile::tempdir().unwrap();
    let state = DaemonState::new(imperium_config::Paths::under(home.path()), settings, None);
    (state, home)
}

#[tokio::test]
async fn enrolment_and_the_work_folder_name_the_checkout_not_the_parent() {
    let parent = tempfile::tempdir().unwrap();
    let paths: Vec<PathBuf> = (0..3)
        .map(|n| repo(parent.path(), &format!("r{n}")))
        .collect();
    let (state, _home) = daemon();
    let (session, _) = state
        .create_session(&parent.path().display().to_string(), None)
        .unwrap();
    let monitor = state.pr_monitor();
    monitor.bind(&state, &session, "owner/r1", 7);
    assert!(monitor.set_switches(&state, session.id(), Some(true), None));

    let entry = monitor.ledger().entry("owner/r1", 7).expect("enrolled");
    assert!(
        same_folder(&entry.project, &paths[1]),
        "the checkout, not the parent folder: {:?}",
        entry.project
    );

    let dir = crate::pr_monitor::work_folder(session.clone(), "owner/r1".into(), None).await;
    assert!(same_folder(&PathBuf::from(dir.unwrap()), &paths[1]));
    // Nothing under the folder is another repository's work folder.
    let other = crate::pr_monitor::work_folder(session.clone(), "owner/r2".into(), None).await;
    assert!(same_folder(&PathBuf::from(other.unwrap()), &paths[2]));
}

#[tokio::test]
async fn a_repository_not_under_the_folders_has_no_work_folder() {
    let parent = tempfile::tempdir().unwrap();
    repo(parent.path(), "r0");
    let (state, _home) = daemon();
    let (session, _) = state
        .create_session(&parent.path().display().to_string(), None)
        .unwrap();
    let refused = crate::pr_monitor::work_folder(session, "owner/else".into(), None).await;
    assert!(refused.is_err_and(|text| text.contains("not this session's origin")));
}

#[test]
fn the_prompt_names_the_checkout_when_the_session_folder_is_a_parent() {
    let parent = Path::new("/work/parents");
    let checkout = parent.join("r1");
    let text = super::wake::in_checkout("do it".into(), &checkout, &parent.display().to_string());
    assert!(text.contains(&checkout.display().to_string()), "{text}");
    assert!(text.ends_with("do it"));
    // The session's own checkout needs no note.
    let own = super::wake::in_checkout("do it".into(), parent, &parent.display().to_string());
    assert_eq!(own, "do it");
}

#[tokio::test]
async fn ownership_of_a_parent_folder_session_is_per_pull_request() {
    let parent = tempfile::tempdir().unwrap();
    for n in 0..2 {
        repo(parent.path(), &format!("r{n}"));
    }
    let (state, _home) = daemon();
    let (session, _) = state
        .create_session(&parent.path().display().to_string(), None)
        .unwrap();
    state.pr_monitor().bind(&state, &session, "owner/r1", 7);
    assert!(
        state
            .pr_monitor()
            .set_switches(&state, session.id(), Some(true), None)
    );
    // Owned only for the pull request the session follows, in a repository under its folder.
    assert!(super::owner::owns(&state, &session, "owner/r1", 7));
    assert!(!super::owner::owns(&state, &session, "owner/r1", 8));
    assert!(!super::owner::owns(&state, &session, "owner/else", 7));
}
