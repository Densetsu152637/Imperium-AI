//! Which way the MCP server reaches the daemon, and the daemon's gate on choosing a session's
//! Ratio profile: only a process of the user's own on the local socket may, so the server
//! connects only over that socket, and a client on loopback TCP is still refused. Nothing here stands in for
//! the user (`treat_every_caller_as_the_user_for_tests` is never set in this binary).

mod support;

use imperium_cli::client::{Client, Route};
use serde_json::json;
use support::mcp::{Mcp, config, daemon_with, me, running_profile, start_daemon};

#[tokio::test]
async fn the_mcp_server_connects_over_the_local_socket_only() {
    let data = tempfile::tempdir().unwrap();
    let endpoint = start_daemon(daemon_with(&config(true), data.path()), data.path(), true).await;
    let mut mcp = Mcp::start(&endpoint, Route::Socket).await;
    assert!(mcp.on_local_socket);

    // The daemon sees the connection on its socket: the refusal is not the loopback one (here
    // the caller is the daemon's own process, which is no person either).
    let project = tempfile::tempdir().unwrap();
    let error = mcp
        .refused(
            "start_session",
            json!({"project_dir": project.path(), "profile": "aedile"}),
        )
        .await;
    assert!(error.contains("-32005"), "{error}");
    assert!(!error.contains("loopback TCP"), "{error}");

    // A socket that does not answer is an error on this route, never a fallback to TCP, while
    // the ordinary route falls back.
    let mut dead = endpoint.clone();
    dead.socket = Some(
        data.path()
            .join("missing.sock")
            .to_string_lossy()
            .into_owned(),
    );
    #[cfg(windows)]
    {
        dead.socket = Some(r"\.\pipe\imperium-test-no-such-pipe".into());
    }
    assert!(
        Client::connect_via(&dead, me(), Route::Socket)
            .await
            .is_err()
    );
    let fallback = Client::connect_via(&dead, me(), Route::SocketFirst)
        .await
        .unwrap();
    assert!(!fallback.on_local_socket());
}

#[tokio::test]
async fn a_client_on_loopback_tcp_may_not_choose_a_profile() {
    let data = tempfile::tempdir().unwrap();
    let endpoint = start_daemon(daemon_with(&config(true), data.path()), data.path(), false).await;
    let mut mcp = Mcp::start(&endpoint, Route::Socket).await;
    assert!(
        !mcp.on_local_socket,
        "an endpoint with no socket is reached over TCP"
    );
    let project = tempfile::tempdir().unwrap();

    let error = mcp
        .refused(
            "start_session",
            json!({"project_dir": project.path(), "profile": "aedile"}),
        )
        .await;
    assert!(error.contains("-32005"), "{error}");
    assert!(error.contains("local socket"), "{error}");

    // The default is no request of the caller's: it falls back to the native loop and says why.
    let started = mcp
        .ok("start_session", json!({"project_dir": project.path()}))
        .await;
    assert_eq!(started["profile"], "native");
    let note = started["note"].as_str().unwrap();
    assert!(note.contains("local socket"), "{note}");
    let id = started["session_id"].as_str().unwrap();
    assert_eq!(
        running_profile(&endpoint, id).await.as_deref(),
        Some("native")
    );
}
