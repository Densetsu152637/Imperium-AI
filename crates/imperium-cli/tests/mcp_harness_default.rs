//! `start_session` through the MCP server picks the Ratio profile a session runs: Emperor when none
//! is named, the native loop for `native`, and the native loop with a note when Ratio is off.
//! Every caller here stands in for the user's own process on the local socket (the gate itself
//! is tested in `mcp_transport.rs`, a binary that never sets that switch).

mod support;

use imperium_cli::client::Route;
use serde_json::json;
use support::mcp::{Mcp, config, daemon_with, running_profile, start_daemon};

async fn mcp(
    ratio: bool,
) -> (
    Mcp,
    imperium_protocol::discovery::DaemonEndpoint,
    tempfile::TempDir,
) {
    imperium_core::treat_every_caller_as_the_user_for_tests(true);
    let data = tempfile::tempdir().unwrap();
    let endpoint = start_daemon(daemon_with(&config(ratio), data.path()), data.path(), false).await;
    (Mcp::start(&endpoint, Route::Socket).await, endpoint, data)
}

#[tokio::test]
async fn a_session_started_without_a_profile_runs_emperor() {
    let (mut mcp, endpoint, _data) = mcp(true).await;
    let project = tempfile::tempdir().unwrap();
    let started = mcp
        .ok("start_session", json!({"project_dir": project.path()}))
        .await;
    assert_eq!(started["profile"], "emperor", "{started}");
    assert!(started.get("note").is_none(), "{started}");
    let id = started["session_id"].as_str().unwrap();
    assert_eq!(
        running_profile(&endpoint, id).await.as_deref(),
        Some("emperor")
    );
}

#[tokio::test]
async fn native_still_runs_the_native_loop_and_emperor_may_be_chosen() {
    let (mut mcp, endpoint, _data) = mcp(true).await;
    let project = tempfile::tempdir().unwrap();
    let native = mcp
        .ok(
            "start_session",
            json!({"project_dir": project.path(), "profile": "native"}),
        )
        .await;
    assert_eq!(native["profile"], "native");
    let id = native["session_id"].as_str().unwrap();
    assert_eq!(
        running_profile(&endpoint, id).await.as_deref(),
        Some("native")
    );

    let emperor = mcp
        .ok(
            "start_session",
            json!({"project_dir": project.path(), "profile": "emperor"}),
        )
        .await;
    let id = emperor["session_id"].as_str().unwrap();
    assert_eq!(
        running_profile(&endpoint, id).await.as_deref(),
        Some("emperor")
    );
}

#[tokio::test]
async fn with_ratio_off_the_default_falls_back_to_native_but_a_named_profile_fails() {
    let (mut mcp, endpoint, _data) = mcp(false).await;
    let project = tempfile::tempdir().unwrap();
    let started = mcp
        .ok("start_session", json!({"project_dir": project.path()}))
        .await;
    assert_eq!(started["profile"], "native");
    let note = started["note"].as_str().unwrap();
    assert!(note.contains("ratio.enabled"), "{note}");
    let id = started["session_id"].as_str().unwrap();
    assert_eq!(
        running_profile(&endpoint, id).await.as_deref(),
        Some("native")
    );

    let error = mcp
        .refused(
            "start_session",
            json!({"project_dir": project.path(), "harness": "emperor"}),
        )
        .await;
    assert!(error.contains("ratio.enabled"), "{error}");
}

#[tokio::test]
async fn harness_is_a_deprecated_alias_of_profile() {
    let (mut mcp, endpoint, _data) = mcp(true).await;
    let project = tempfile::tempdir().unwrap();
    let started = mcp
        .ok(
            "start_session",
            json!({"project_dir": project.path(), "harness": "emperor"}),
        )
        .await;
    assert_eq!(started["profile"], "emperor");
    let id = started["session_id"].as_str().unwrap();
    assert_eq!(
        running_profile(&endpoint, id).await.as_deref(),
        Some("emperor")
    );

    let error = mcp
        .refused(
            "start_session",
            json!({"project_dir": project.path(), "profile": "emperor", "harness": "native"}),
        )
        .await;
    assert!(error.contains("not both"), "{error}");
}

#[tokio::test]
async fn a_profile_without_a_turn_entry_cannot_be_a_root() {
    let (mut mcp, _endpoint, _data) = mcp(true).await;
    let project = tempfile::tempdir().unwrap();
    for name in ["aedile", "apparitor", "quaestor"] {
        let error = mcp
            .refused(
                "start_session",
                json!({"project_dir": project.path(), "profile": name}),
            )
            .await;
        assert!(error.contains("no turn entry"), "{name}: {error}");
    }
}

#[tokio::test]
async fn start_session_with_a_worktree_outside_git_fails_loudly_and_starts_nothing() {
    let (mut mcp, _endpoint, _data) = mcp(true).await;
    let project = tempfile::tempdir().unwrap();
    let error = mcp
        .refused(
            "start_session",
            json!({"project_dir": project.path(), "worktree": true}),
        )
        .await;
    assert!(
        error.contains("not in a git repository") || error.contains("git repository"),
        "{error}"
    );
    let listed = mcp.ok("list_sessions", json!({})).await;
    assert!(listed.to_string().contains("\"sessions\":[]"), "{listed}");
}

#[tokio::test]
async fn start_session_with_a_worktree_while_worktrees_are_off_fails_and_archives_the_session() {
    imperium_core::treat_every_caller_as_the_user_for_tests(true);
    let data = tempfile::tempdir().unwrap();
    let config = format!("{}[worktrees]\nmode = \"off\"\n", config(true));
    let endpoint = start_daemon(daemon_with(&config, data.path()), data.path(), false).await;
    let mut mcp = Mcp::start(&endpoint, Route::Socket).await;
    let repo = tempfile::tempdir().unwrap();
    for args in [
        &["init", "-q"][..],
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "i",
        ],
    ] {
        let status = std::process::Command::new("git")
            .current_dir(repo.path())
            .args(args)
            .status()
            .unwrap();
        assert!(status.success());
    }
    let error = mcp
        .refused(
            "start_session",
            json!({"project_dir": repo.path(), "worktree": true}),
        )
        .await;
    assert!(error.contains("worktrees.mode is off"), "{error}");
    let listed = mcp.ok("list_sessions", json!({})).await;
    assert_eq!(
        listed["sessions"].as_array().unwrap().len(),
        0,
        "{listed} after {error}"
    );
}
