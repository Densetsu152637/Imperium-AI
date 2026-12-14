//! Roadmap node MODE through the daemon: every session has a mode, chat (the native loop) or
//! code (a Ratio harness). The default is the environment's (chat in Home, code elsewhere when
//! Ratio is on), `session.create` `mode` and `session.control` `set_mode` name one, and a mode
//! and a harness named together must agree.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use imperium_core::{Connection, DaemonState};
use imperium_protocol::jsonrpc::{Outcome, Response};
use serde_json::{Value, json};

fn daemon(home: &Path, extra: &str) -> Arc<DaemonState> {
    daemon_with_secrets(home, extra, Arc::new(imperium_config::MemorySecrets::new()))
}

fn daemon_with_secrets(
    home: &Path,
    extra: &str,
    secrets: Arc<dyn imperium_config::SecretStore>,
) -> Arc<DaemonState> {
    let config = format!(
        "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"http://127.0.0.1:9/v1\"\n\
         [workflow]\nenabled = false\n[memory]\nenabled = false\n{extra}"
    );
    let paths = imperium_config::Paths::under(home);
    std::fs::create_dir_all(paths.user_config_file().parent().unwrap()).unwrap();
    std::fs::write(paths.user_config_file(), config).unwrap();
    let loaded =
        imperium_config::load(&paths, None, std::iter::empty::<(String, String)>()).unwrap();
    // An in-memory secret store: the real OS keychain blocks on a headless macOS runner.
    let state = DaemonState::with_secrets(paths, loaded.settings().unwrap(), None, secrets);
    state.remember_config(&loaded);
    state
}

fn connect(state: &Arc<DaemonState>) -> Connection {
    imperium_core::treat_every_caller_as_the_user_for_tests(true);
    let mut connection = Connection::new(Arc::clone(state));
    let frame = json!({"jsonrpc": "2.0", "id": 1, "method": "system.handshake", "params":
        {"client": {"name": "test", "version": "0"}, "protocol": {"major": 0, "minor": 115}}});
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

const RATIO_ON: &str = "[ratio]\nenabled = true";

async fn create(
    connection: &mut Connection,
    project: &Path,
    extra: Value,
) -> Result<String, String> {
    let mut params = json!({"project_dir": project.to_string_lossy()});
    for (key, value) in extra.as_object().unwrap() {
        params[key] = value.clone();
    }
    rpc(connection, "session.create", params)
        .await
        .map(|created| created["session_id"].as_str().unwrap().to_owned())
}

async fn create_home(connection: &mut Connection, extra: Value) -> String {
    rpc(connection, "session.create", extra)
        .await
        .expect("created in Home")["session_id"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn home_defaults_to_chat_even_with_ratio_on_and_a_selected_harness() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon(
        home.path(),
        "[ratio]\nenabled = true\n[harness]\nselect = \"consul\"",
    );
    let mut user = connect(&state);
    let id = create_home(&mut user, json!({})).await;
    let shown = summary(&mut user, &id).await;
    assert_eq!(shown["mode"], "chat");
    assert_eq!(shown["harness"]["name"], "native");
}

#[tokio::test]
async fn a_custom_environment_defaults_to_work_when_ratio_is_on() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), RATIO_ON);
    let project = tempfile::tempdir().unwrap();
    let mut user = connect(&state);
    let id = create(&mut user, project.path(), json!({})).await.unwrap();
    let shown = summary(&mut user, &id).await;
    assert_eq!(shown["mode"], "code");
    assert_eq!(shown["harness"]["name"], "std:default");
}

#[tokio::test]
async fn a_custom_environment_work_mode_runs_the_selected_harness() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon(
        home.path(),
        "[ratio]\nenabled = true\n[harness]\nselect = \"consul\"",
    );
    let project = tempfile::tempdir().unwrap();
    let mut user = connect(&state);
    let id = create(&mut user, project.path(), json!({})).await.unwrap();
    let shown = summary(&mut user, &id).await;
    assert_eq!(shown["mode"], "code");
    assert_eq!(shown["harness"]["name"], "user:consul");
}

#[tokio::test]
async fn a_custom_environment_stays_in_chat_while_ratio_is_off() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "");
    let project = tempfile::tempdir().unwrap();
    let mut user = connect(&state);
    let id = create(&mut user, project.path(), json!({})).await.unwrap();
    let shown = summary(&mut user, &id).await;
    assert_eq!(shown["mode"], "chat");
    assert_eq!(shown["harness"]["name"], "native");
}

#[tokio::test]
async fn a_named_mode_overrides_the_environment_default() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), RATIO_ON);
    let project = tempfile::tempdir().unwrap();
    let mut user = connect(&state);
    let chat = create(&mut user, project.path(), json!({"mode": "chat"}))
        .await
        .unwrap();
    assert_eq!(summary(&mut user, &chat).await["mode"], "chat");
    let work = create_home(&mut user, json!({"mode": "code"})).await;
    let shown = summary(&mut user, &work).await;
    assert_eq!(shown["mode"], "code");
    assert_eq!(shown["harness"]["name"], "std:default");
}

#[tokio::test]
async fn work_mode_asked_for_by_name_is_refused_while_ratio_is_off() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "");
    let mut user = connect(&state);
    let refused = rpc(&mut user, "session.create", json!({"mode": "code"}))
        .await
        .expect_err("refused");
    assert!(refused.contains("ratio.enabled"), "{refused}");
}

#[tokio::test]
async fn a_mode_and_a_harness_that_disagree_are_refused() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), RATIO_ON);
    let mut user = connect(&state);
    let refused = rpc(
        &mut user,
        "session.create",
        json!({"mode": "chat", "harness": "consul"}),
    )
    .await
    .expect_err("refused");
    assert!(refused.contains("code mode"), "{refused}");
    let agreed = create_home(&mut user, json!({"mode": "code", "harness": "consul"})).await;
    assert_eq!(summary(&mut user, &agreed).await["mode"], "code");
}

#[tokio::test]
async fn set_mode_switches_between_chat_and_work_and_reports_both() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), RATIO_ON);
    let mut user = connect(&state);
    let id = create_home(&mut user, json!({})).await;
    assert_eq!(summary(&mut user, &id).await["mode"], "chat");

    let work = rpc(
        &mut user,
        "session.control",
        json!({"session_id": id, "action": "set_mode", "mode": "code"}),
    )
    .await
    .expect("switched");
    assert_eq!(work["mode"], "code");
    assert_eq!(work["previous_mode"], "chat");
    assert_eq!(work["harness"]["name"], "std:default");
    let shown = summary(&mut user, &id).await;
    assert_eq!(shown["mode"], "code");

    // Already in code: nothing changes.
    let again = rpc(
        &mut user,
        "session.control",
        json!({"session_id": id, "action": "set_mode", "mode": "code"}),
    )
    .await
    .unwrap();
    assert_eq!(again["previous_mode"], "code");

    let chat = rpc(
        &mut user,
        "session.control",
        json!({"session_id": id, "action": "set_mode", "mode": "chat"}),
    )
    .await
    .unwrap();
    assert_eq!(chat["mode"], "chat");
    assert_eq!(chat["previous_mode"], "code");
    assert_eq!(summary(&mut user, &id).await["harness"]["name"], "native");

    let missing = rpc(
        &mut user,
        "session.control",
        json!({"session_id": id, "action": "set_mode"}),
    )
    .await
    .expect_err("needs mode");
    assert!(missing.contains("needs mode"), "{missing}");
}

#[tokio::test]
async fn set_mode_work_is_refused_while_ratio_is_off() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "");
    let mut user = connect(&state);
    let id = create_home(&mut user, json!({})).await;
    let refused = rpc(
        &mut user,
        "session.control",
        json!({"session_id": id, "action": "set_mode", "mode": "code"}),
    )
    .await
    .expect_err("refused");
    assert!(refused.contains("code mode"), "{refused}");
    assert!(refused.contains("ratio.enabled"), "{refused}");
    assert_eq!(summary(&mut user, &id).await["mode"], "chat");
}

#[tokio::test]
async fn a_set_harness_switch_changes_the_mode_it_reports() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), RATIO_ON);
    let mut user = connect(&state);
    let id = create_home(&mut user, json!({})).await;
    let switched = rpc(
        &mut user,
        "session.control",
        json!({"session_id": id, "action": "set_harness", "harness": "consul"}),
    )
    .await
    .unwrap();
    assert_eq!(switched["mode"], "code");
    assert_eq!(switched["previous_mode"], "chat");
}

/// A restart resumes each session in the mode it was last in, whatever the environment's
/// default is now.
#[tokio::test]
async fn a_resumed_session_keeps_the_mode_it_recorded() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let (work, chat) = {
        let state = daemon(home.path(), RATIO_ON);
        let mut user = connect(&state);
        // Started in code (the custom environment's default), and switched to chat.
        let work = create(&mut user, project.path(), json!({})).await.unwrap();
        let chat = create(&mut user, project.path(), json!({})).await.unwrap();
        rpc(
            &mut user,
            "session.control",
            json!({"session_id": chat, "action": "set_mode", "mode": "chat"}),
        )
        .await
        .unwrap();
        (work, chat)
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    for id in [&work, &chat] {
        touch_journal(home.path(), id);
    }
    let restarted = daemon(home.path(), RATIO_ON);
    assert_eq!(restarted.resume_sessions(), 2);
    let mut user = connect(&restarted);
    assert_eq!(summary(&mut user, &work).await["mode"], "code");
    assert_eq!(summary(&mut user, &chat).await["mode"], "chat");
}

fn touch_journal(home: &Path, id: &str) {
    let path = imperium_config::Paths::under(home)
        .data_dir()
        .join("sessions")
        .join(format!("{id}.jsonl"));
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
}
