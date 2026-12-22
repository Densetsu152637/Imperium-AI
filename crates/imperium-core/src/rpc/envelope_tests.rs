//! The local operator's approved reference, through the daemon's normal RPC entry point.

use std::path::Path;
use std::sync::{Arc, Barrier};

use imperium_protocol::PROTOCOL_VERSION;
use imperium_protocol::jsonrpc::{ErrorObject, Outcome, codes};
use imperium_protocol::methods::{
    EnvironmentCreate, EnvironmentRemoveFolder, Handshake, Method, SessionCreate,
    SessionPrepareEnvelope,
};
use serde_json::{Value, json};

use super::caller_key_tests::{
    ENVELOPED_FILE, NOTE_CONTENTS, UNLISTED_FILE, envelope_daemon, envelope_model,
    verify_envelope_journal, verify_envelope_turn,
};
use super::{Connection, Handled};
use crate::DaemonState;

fn call(connection: &mut Connection, method: &str, params: Value) -> Handled {
    connection.handle_text(
        &json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string(),
    )
}

fn handshaken(mut connection: Connection) -> Connection {
    result(&call(
        &mut connection,
        Handshake::NAME,
        json!({
            "client": {"name": "test", "version": "0"},
            "protocol": {"major": PROTOCOL_VERSION.major, "minor": PROTOCOL_VERSION.minor}
        }),
    ))
    .expect("handshake succeeds");
    connection
}

fn idle_daemon(home: &Path) -> Arc<DaemonState> {
    envelope_daemon(home, "http://127.0.0.1:1/v1")
}

fn operator(state: &Arc<DaemonState>) -> Connection {
    handshaken(Connection::new(Arc::clone(state)).as_desktop_app_for_tests())
}

fn result(handled: &Handled) -> Result<&Value, &ErrorObject> {
    match &handled
        .response
        .as_ref()
        .expect("an immediate RPC response")
        .outcome
    {
        Outcome::Result(result) => Ok(result),
        Outcome::Error(error) => Err(error),
    }
}

fn prepare(connection: &mut Connection, folder: &Path, expires_at_ms: u64) -> Handled {
    let canonical = folder.canonicalize().unwrap();
    call(
        connection,
        SessionPrepareEnvelope::NAME,
        json!({
            "project_dir": canonical,
            "permission_envelope": {"paths": [ENVELOPED_FILE], "expires_at_ms": expires_at_ms}
        }),
    )
}

fn approve(connection: &mut Connection, folder: &Path) -> String {
    let prepared = prepare(connection, folder, imperium_api::time::unix_ms() + 60_000);
    let payload = result(&prepared).expect("local operator may issue approval");
    let approval_id = payload["approval_id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .expect("the daemon issued a reference");
    assert_eq!(*payload, json!({"approval_id": approval_id}));
    approval_id.to_owned()
}

fn claim_params(folder: &Path, approval_id: &str) -> Value {
    json!({
        "project_dir": folder,
        "permission_envelope_ref": approval_id,
        "temporary_environment": true,
        "worktree": false,
        "harness": "native",
        "release_on_idle": true
    })
}

fn assert_rejected(handled: &Handled, code: i32, approval_id: Option<&str>) {
    let error = result(handled).expect_err("RPC must refuse the request");
    assert_eq!(error.code, code, "unexpected RPC error");
    assert!(handled.subscription.is_none());
    if let Some(approval_id) = approval_id {
        assert!(!serde_json::to_string(error).unwrap().contains(approval_id));
    }
}

#[tokio::test]
async fn only_the_local_operator_can_issue_or_use_a_reference() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = idle_daemon(home.path());
    let mut operator = operator(&state);
    let mut loopback = handshaken(Connection::new(Arc::clone(&state)));
    assert_rejected(
        &prepare(
            &mut loopback,
            project.path(),
            imperium_api::time::unix_ms() + 60_000,
        ),
        codes::FORBIDDEN,
        None,
    );
    assert_rejected(
        &prepare(&mut operator, project.path(), 0),
        codes::INVALID_PARAMS,
        None,
    );
    let approval_id = approve(&mut operator, project.path());
    let params = claim_params(project.path(), &approval_id);
    assert_rejected(
        &call(&mut loopback, SessionCreate::NAME, params.clone()),
        codes::FORBIDDEN,
        Some(&approval_id),
    );
    let created = call(&mut operator, SessionCreate::NAME, params);
    assert_grant(result(&created).expect("unauthorized use did not spend the grant"));
}

#[tokio::test]
async fn reference_rejects_workspace_and_authority_overrides() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let wrong_folder = tempfile::tempdir().unwrap();
    let state = idle_daemon(home.path());
    let mut operator = operator(&state);

    for (field, value) in [
        ("project_dir", Value::Null),
        ("project_dir", json!(".")),
        ("project_dir", json!(wrong_folder.path())),
        ("environment_id", json!("home")),
        ("subfolder", json!("nested")),
        ("worktree", json!(true)),
        ("worktree_branch", json!("other")),
        ("read_only", json!(false)),
        ("model", json!("fake:m")),
        ("harness", json!("user:consul")),
        ("mode", json!("code")),
        ("caller_key", json!(true)),
        (
            "permission_envelope",
            json!({
                "paths": [ENVELOPED_FILE], "expires_at_ms": imperium_api::time::unix_ms() + 60_000
            }),
        ),
    ] {
        let approval_id = approve(&mut operator, project.path());
        let mut params = claim_params(project.path(), &approval_id);
        params[field] = value;
        let refused = call(&mut operator, SessionCreate::NAME, params);
        assert_rejected(&refused, codes::INVALID_PARAMS, Some(&approval_id));
    }
    assert!(state.sessions().is_empty());
}

fn assert_grant(created: &Value) -> &str {
    assert!(created["caller_key"].is_null());
    assert_eq!(created["worktrees"], json!([]));
    created["permission_envelope_id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .expect("create returns a non-empty audit ID")
}

#[tokio::test]
async fn concurrent_claims_create_one_enveloped_session_and_spend_the_reference() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = idle_daemon(home.path());
    let approval_id = approve(&mut operator(&state), project.path());
    let mut params = claim_params(project.path(), &approval_id);
    // A claimant disconnects when its blocking task finishes. Keep the winner for inspection.
    params["release_on_idle"] = json!(false);
    let first_claimant = operator(&state);
    let second_claimant = operator(&state);
    let ready = Arc::new(Barrier::new(2));
    let claim = |mut claimant| {
        let ready = Arc::clone(&ready);
        let params = params.clone();
        tokio::task::spawn_blocking(move || {
            ready.wait();
            call(&mut claimant, SessionCreate::NAME, params)
        })
    };
    let first = claim(first_claimant);
    let second = claim(second_claimant);
    let (first, second) = tokio::join!(first, second);
    let first = first.unwrap();
    let second = second.unwrap();
    let (winner, loser) = if result(&first).is_ok() {
        (&first, &second)
    } else {
        (&second, &first)
    };
    assert_grant(result(winner).expect("exactly one claim succeeds"));
    assert_rejected(loser, codes::INVALID_PARAMS, Some(&approval_id));
    let replay = call(&mut operator(&state), SessionCreate::NAME, params);
    assert_rejected(&replay, codes::INVALID_PARAMS, Some(&approval_id));
    assert_eq!(state.sessions().len(), 1);
}

#[tokio::test]
async fn a_workspace_binding_failure_after_claim_still_spends_the_reference() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let extra = tempfile::tempdir().unwrap();
    let state = idle_daemon(home.path());
    let mut operator = operator(&state);
    let environment = call(
        &mut operator,
        EnvironmentCreate::NAME,
        json!({"name": "Two roots", "folders": [project.path(), extra.path()]}),
    );
    let environment_id = result(&environment).expect("the test environment exists")["id"]
        .as_str()
        .unwrap();
    let approval_id = approve(&mut operator, project.path());

    let params = claim_params(project.path(), &approval_id);
    let refused = call(&mut operator, SessionCreate::NAME, params.clone());
    assert_rejected(&refused, codes::INVALID_PARAMS, Some(&approval_id));
    assert!(state.sessions().is_empty());

    let removed = call(
        &mut operator,
        EnvironmentRemoveFolder::NAME,
        json!({"id": environment_id, "folder": extra.path()}),
    );
    result(&removed).expect("the environment now has just the approved root");
    let replay = call(&mut operator, SessionCreate::NAME, params);
    assert_rejected(&replay, codes::INVALID_PARAMS, Some(&approval_id));

    let fresh_id = approve(&mut operator, project.path());
    let created = call(
        &mut operator,
        SessionCreate::NAME,
        claim_params(project.path(), &fresh_id),
    );
    assert_grant(result(&created).expect("a fresh reference works after fixing the workspace"));
}

#[tokio::test]
async fn referenced_approval_matches_and_is_logged_while_unlisted_work_still_prompts() {
    let (url, model) = envelope_model().await;
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = envelope_daemon(home.path(), &url);
    let mut issuer = operator(&state);
    let approval_id = approve(&mut issuer, project.path());
    let mut claimant = operator(&state);
    let mut handled = call(
        &mut claimant,
        SessionCreate::NAME,
        claim_params(project.path(), &approval_id),
    );
    let created = result(&handled).expect("the exact approved workspace starts");
    let audit_id = assert_grant(created).to_owned();
    let session_id = created["session_id"].as_str().unwrap().to_owned();
    assert!(!created.to_string().contains(&approval_id));
    let session = state.session(&session_id).unwrap();
    assert_eq!(state.summary(&session).harness.unwrap().name, "native");
    verify_envelope_turn(&mut claimant, handled.subscription.take().unwrap()).await;
    assert_eq!(
        std::fs::read_to_string(project.path().join(ENVELOPED_FILE)).unwrap(),
        NOTE_CONTENTS
    );
    assert!(!project.path().join(UNLISTED_FILE).try_exists().unwrap());
    verify_envelope_journal(home.path(), &session_id, &audit_id);

    let ordinary = call(
        &mut claimant,
        SessionCreate::NAME,
        json!({"project_dir": project.path()}),
    );
    let ordinary = result(&ordinary).expect("ordinary create still works");
    assert!(ordinary["permission_envelope_id"].is_null());
    let ordinary_id = ordinary["session_id"].as_str().unwrap();
    assert!(
        !state
            .session(ordinary_id)
            .unwrap()
            .has_permission_envelope()
    );

    model.abort();
    let _ = model.await;
}
