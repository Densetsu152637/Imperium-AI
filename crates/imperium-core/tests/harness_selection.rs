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
