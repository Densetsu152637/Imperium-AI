//! RatioHost stage 4 through the daemon: `session.create`'s `harness`, `SessionSummary.harness`,
//! pinning (a changed package does not run until it is selected again), `session.control`
//! `set_harness`, and `harnesses.list` showing the user's folder replacing the shipped package.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use imperium_core::{Connection, DaemonState};
use imperium_protocol::jsonrpc::{Outcome, Response};
use serde_json::{Value, json};

fn daemon(home: &Path, extra: &str) -> Arc<DaemonState> {
    let config = format!(
        "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"http://127.0.0.1:9/v1\"\n\
         [workflow]\nenabled = false\n[memory]\nenabled = false\n{extra}"
    );
    let paths = imperium_config::Paths::under(home);
    std::fs::create_dir_all(paths.user_config_file().parent().unwrap()).unwrap();
    std::fs::write(paths.user_config_file(), config).unwrap();
    let loaded =
        imperium_config::load(&paths, None, std::iter::empty::<(String, String)>()).unwrap();
    let state = DaemonState::new(paths, loaded.settings().unwrap(), None);
    state.remember_config(&loaded);
    state
}

fn connect(state: &Arc<DaemonState>) -> Connection {
    imperium_core::treat_every_caller_as_the_user_for_tests(true);
    let mut connection = Connection::new(Arc::clone(state));
    let frame = json!({"jsonrpc": "2.0", "id": 1, "method": "system.handshake", "params":
        {"client": {"name": "test", "version": "0"}, "protocol": {"major": 0, "minor": 103}}});
    connection.handle_text(&frame.to_string());
    connection
}

async fn rpc(connection: &mut Connection, method: &str, params: Value) -> Result<Value, String> {
    let frame = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    let handled = connection.handle_text(&frame.to_string());
    let Response { outcome, .. } = match (handled.response, handled.deferred) {
        (Some(response), _) => response,
        (None, Some(deferred)) => tokio::time::timeout(Duration::from_secs(60), deferred)
            .await
            .expect("the reply arrives"),
        (None, None) => panic!("no reply to {method}"),
    };
    match outcome {
        Outcome::Result(value) => Ok(value),
        Outcome::Error(error) => Err(error.message),
    }
}

async fn summary(connection: &mut Connection, id: &str) -> Value {
    let listed = rpc(connection, "session.list", json!({})).await.unwrap();
    listed["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["session_id"] == id)
        .cloned()
        .expect("the session is listed")
}

/// Copies the shipped Consul into `<config>/harnesses/consul/` with a marker that changes its
/// hash.
fn user_consul(config: &Path, mark: &str) {
    let shipped = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../harnesses/consul");
    let folder = config.join("harnesses/consul");
    std::fs::create_dir_all(&folder).unwrap();
    for name in ["main.ratio", "methods.ratio", "review.ratio"] {
        let mut text = std::fs::read_to_string(shipped.join(name)).unwrap();
        if name == "main.ratio" {
            text.push_str(&format!("\nconst RH4_MARK = \"{mark}\"\n"));
        }
        std::fs::write(folder.join(name), text).unwrap();
    }
}

#[tokio::test]
async fn a_session_pins_its_harness_until_the_user_selects_again() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "[ratio]\nenabled = true");
    let config = imperium_config::Paths::under(home.path())
        .config_dir()
        .to_path_buf();
    let project = tempfile::tempdir().unwrap();
    let mut user = connect(&state);
    let created = rpc(
        &mut user,
        "session.create",
        json!({"project_dir": project.path().to_string_lossy(), "harness": "consul"}),
    )
    .await
    .expect("created");
    let id = created["session_id"].as_str().unwrap().to_owned();
    let first = summary(&mut user, &id).await;
    assert_eq!(first["harness"]["name"], "user:consul");
    assert_eq!(first["harness"]["profile"], "consul");
    assert_eq!(first["harness"]["source"], "user (shipped)");
    let shipped_hash = first["harness"]["hash"].clone();

    // The user's folder replaces the shipped package: listed as the one that runs, but the
    // session keeps the version it pinned.
    user_consul(&config, "a");
    let listed = rpc(&mut user, "harnesses.list", json!({})).await.unwrap();
    let rows: Vec<&Value> = listed["packages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| p["name"] == "user:consul")
        .collect();
    assert_eq!(rows.len(), 2, "{listed:#}");
    let mine = rows.iter().find(|p| p["source"] == "user").unwrap();
    assert_eq!(mine["active"], true);
    assert!(
        rows.iter()
            .any(|p| p["source"] == "user (shipped)" && p["active"] == false)
    );
    assert_ne!(mine["hash"], shipped_hash);
    assert_eq!(
        summary(&mut user, &id).await["harness"]["hash"],
        shipped_hash
    );

    // Selected again: the new version runs, and the answer has the diff.
    let switched = rpc(
        &mut user,
        "session.control",
        json!({"session_id": id, "action": "set_harness", "harness": "user:consul"}),
    )
    .await
    .expect("switched between turns");
    assert_eq!(switched["harness"]["hash"], mine["hash"]);
    assert_eq!(switched["previous_harness"]["hash"], shipped_hash);
    assert_eq!(
        summary(&mut user, &id).await["harness"]["hash"],
        mine["hash"]
    );

    // And back to the native loop.
    let native = rpc(
        &mut user,
        "session.control",
        json!({"session_id": id, "action": "set_harness", "harness": "native"}),
    )
    .await
    .unwrap();
    assert_eq!(native["harness"]["name"], "native");
    assert_eq!(summary(&mut user, &id).await["harness"]["name"], "native");
}

#[tokio::test]
async fn a_harness_session_needs_ratio_enabled() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "");
    let project = tempfile::tempdir().unwrap();
    let mut user = connect(&state);
    let refused = rpc(
        &mut user,
        "session.create",
        json!({"project_dir": project.path().to_string_lossy(), "harness": "consul"}),
    )
    .await
    .expect_err("refused");
    assert!(refused.contains("ratio.enabled"), "{refused}");
    // The native loop needs nothing.
    let created = rpc(
        &mut user,
        "session.create",
        json!({"project_dir": project.path().to_string_lossy(), "harness": "native"}),
    )
    .await
    .unwrap();
    let id = created["session_id"].as_str().unwrap().to_owned();
    assert_eq!(summary(&mut user, &id).await["harness"]["name"], "native");
}

/// A model that answers `done` and keeps every request body.
async fn recording_model(requests: Arc<std::sync::Mutex<Vec<Value>>>) -> String {
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
            let requests = Arc::clone(&requests);
            async move {
                requests.lock().unwrap().push(body);
                let chunk = json!({"choices": [{"delta": {"content": "done"}}]});
                (
                    [("content-type", "text/event-stream")],
                    format!("data: {chunk}\n\ndata: [DONE]\n\n"),
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    url
}

fn daemon_at(home: &Path, url: &str, extra: &str) -> Arc<DaemonState> {
    let config = format!(
        "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"{url}\"\n\
         [workflow]\nenabled = false\n[memory]\nenabled = false\n{extra}"
    );
    let paths = imperium_config::Paths::under(home);
    std::fs::create_dir_all(paths.user_config_file().parent().unwrap()).unwrap();
    std::fs::write(paths.user_config_file(), config).unwrap();
    let loaded =
        imperium_config::load(&paths, None, std::iter::empty::<(String, String)>()).unwrap();
    let state = DaemonState::new(paths, loaded.settings().unwrap(), None);
    state.remember_config(&loaded);
    state
}

/// RatioHost D8 (F1 of the stage's review): a selected profile's `tools` narrow the session's
/// root, its `model` is the session's model and its body is in the system prompt; none of them
/// fails open.
#[tokio::test]
async fn a_selected_profiles_tools_model_and_body_apply_to_the_session() {
    use imperium_protocol::session::SessionEvent;
    let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let url = recording_model(Arc::clone(&requests)).await;
    let home = tempfile::tempdir().unwrap();
    let state = daemon_at(home.path(), &url, "");
    let config = imperium_config::Paths::under(home.path())
        .config_dir()
        .to_path_buf();
    std::fs::create_dir_all(config.join("agents")).unwrap();
    std::fs::write(
        config.join("agents/reader.md"),
        "---\nname: reader\ndescription: reads only\ntools: Read\nmodel: fake:small\n---\n\
         READER-BODY-MARKER: only read.\n",
    )
    .unwrap();
    let project = tempfile::tempdir().unwrap();
    let (session, mut events) = state
        .create_session_with(
            &project.path().to_string_lossy(),
            None,
            imperium_core::SessionOptions {
                harness: Some("reader".into()),
                ..imperium_core::SessionOptions::default()
            },
        )
        .expect("an ordinary agent selected by name starts");
    session.send("hello".into()).unwrap();
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            match events.recv().await.unwrap().event {
                SessionEvent::TurnCompleted { .. } => break,
                SessionEvent::TurnFailed { message } => panic!("{message}"),
                _ => {}
            }
        }
    })
    .await
    .expect("the turn ends");
    let sent = requests.lock().unwrap().clone();
    let first = sent.first().expect("the model was called");
    assert_eq!(first["model"], "small", "the profile's model: {first}");
    let names: Vec<&str> = first["tools"]
        .as_array()
        .map(|tools| {
            tools
                .iter()
                .filter_map(|t| t["function"]["name"].as_str())
                .collect()
        })
        .unwrap_or_default();
    assert!(
        names.iter().all(|n| *n == "read_file"),
        "only the listed tool is offered: {names:?}"
    );
    assert!(names.contains(&"read_file"), "{names:?}");
    let system = first["messages"][0]["content"].to_string();
    assert!(system.contains("READER-BODY-MARKER"), "{system}");
}

/// A running session cannot take a profile's tools, model or body in part: the selection is
/// refused with the way to get it.
#[tokio::test]
async fn a_profile_with_tools_is_not_applied_in_part_to_a_running_session() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "[ratio]\nenabled = true");
    let config = imperium_config::Paths::under(home.path())
        .config_dir()
        .to_path_buf();
    std::fs::create_dir_all(config.join("agents")).unwrap();
    std::fs::write(
        config.join("agents/reader.md"),
        "---\nname: reader\ndescription: d\ntools: Read\n---\nOnly read.\n",
    )
    .unwrap();
    let project = tempfile::tempdir().unwrap();
    let mut user = connect(&state);
    let created = rpc(
        &mut user,
        "session.create",
        json!({"project_dir": project.path().to_string_lossy()}),
    )
    .await
    .unwrap();
    let id = created["session_id"].as_str().unwrap().to_owned();
    let refused = rpc(
        &mut user,
        "session.control",
        json!({"session_id": id, "action": "set_harness", "harness": "reader"}),
    )
    .await
    .expect_err("refused");
    assert!(
        refused.contains("`tools`") && refused.contains("session starts"),
        "{refused}"
    );
}

/// A plain agent file named `consul` does not turn `--harness consul` into a native run.
#[tokio::test]
async fn a_plain_agent_named_like_a_harness_profile_does_not_shadow_it() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "[ratio]\nenabled = true");
    let config = imperium_config::Paths::under(home.path())
        .config_dir()
        .to_path_buf();
    std::fs::create_dir_all(config.join("agents")).unwrap();
    std::fs::write(
        config.join("agents/consul.md"),
        "---\nname: consul\ndescription: a plain subagent\n---\nHelp.\n",
    )
    .unwrap();
    let project = tempfile::tempdir().unwrap();
    let mut user = connect(&state);
    let created = rpc(
        &mut user,
        "session.create",
        json!({"project_dir": project.path().to_string_lossy(), "harness": "consul"}),
    )
    .await
    .unwrap();
    let id = created["session_id"].as_str().unwrap().to_owned();
    assert_eq!(
        summary(&mut user, &id).await["harness"]["name"],
        "user:consul"
    );
}

/// A harness the daemon refuses leaves nothing behind: no worktree, no branch, no session
/// (F4 of the stage's review).
#[tokio::test]
async fn a_refused_harness_leaves_no_worktree_branch_or_session_behind() {
    let home = tempfile::tempdir().unwrap();
    // `ratio.enabled` is off, so `consul` is refused.
    let state = daemon(home.path(), "");
    let repo = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(repo.path())
            .args(["-c", "user.email=t@example.com", "-c", "user.name=t"])
            .args(["-c", "commit.gpgsign=false", "-c", "init.defaultBranch=main"])
            .args(args)
            .output()
            .expect("git runs");
        assert!(out.status.success(), "{args:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    };
    git(&["init", "-q"]);
    std::fs::write(repo.path().join("a.txt"), "a").unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "init"]);
    let mut user = connect(&state);
    let env = rpc(
        &mut user,
        "environments.create",
        json!({"name": "Repo", "folders": [repo.path().to_string_lossy()]}),
    )
    .await
    .unwrap();
    let env = env["id"].as_str().unwrap().to_owned();
    let before = git(&["branch", "--list"]);
    let worktrees_before = git(&["worktree", "list"]);
    let refused = rpc(
        &mut user,
        "session.create",
        json!({"environment_id": env, "worktree": true, "harness": "consul"}),
    )
    .await
    .expect_err("refused");
    assert!(refused.contains("ratio.enabled"), "{refused}");
    assert_eq!(git(&["branch", "--list"]), before, "no branch was made");
    assert_eq!(git(&["worktree", "list"]), worktrees_before, "no worktree");
    let listed = rpc(&mut user, "session.list", json!({})).await.unwrap();
    assert!(listed["sessions"].as_array().unwrap().is_empty());
}
