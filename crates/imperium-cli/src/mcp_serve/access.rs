//! The tools that ask to widen an environment: `add_environment_folder` and
//! `add_environment_memory`.
//!
//! The harness only *requests*. The daemon decides (`environments.request_folder` and
//! `environments.request_memory`): it refuses folders it never hands out (system folders, the
//! home folder, credential stores, its own data) and entries `memory_remember` would refuse,
//! applies a request the user's own configuration allows, and otherwise queues an approval the
//! user answers in the app. The harness has no tool to answer it. A request that is not answered
//! while the call waits comes back `pending` and is applied when the user approves.

use serde_json::{Value, json};

use super::{Hub, raw_arg, required, tool, wait_arg};

/// Runs access tool `name`; `None` when it is not one.
pub(super) async fn run(hub: &Hub, name: &str, args: &Value) -> Option<Result<Value, String>> {
    Some(match name {
        "add_environment_folder" => add_folder(hub, args).await,
        "add_environment_memory" => add_memory(hub, args).await,
        _ => return None,
    })
}

/// The seconds a call waits for the user's answer, from `wait_timeout_s` (none: reply at once).
fn wait_seconds(args: &Value) -> Option<u64> {
    wait_arg(args, "wait_timeout_s").map(|wait| wait.as_secs())
}

async fn add_folder(hub: &Hub, args: &Value) -> Result<Value, String> {
    let id = super::resolve_environment(hub, required(args, "environment")?).await?;
    let mut params = json!({"id": id, "folder": required(args, "folder")?});
    if let Some(wait) = wait_seconds(args) {
        params["wait_s"] = json!(wait);
    }
    let answer = hub.call("environments.request_folder", params).await?;
    Ok(report(&answer))
}

async fn add_memory(hub: &Hub, args: &Value) -> Result<Value, String> {
    let id = super::resolve_environment(hub, required(args, "environment")?).await?;
    let body = raw_arg(args, "body").ok_or("body is required")?;
    let mut params = json!({
        "id": id,
        "name": required(args, "name")?,
        "description": required(args, "description")?,
        "kind": required(args, "type")?,
        "body": body,
    });
    if let Some(wait) = wait_seconds(args) {
        params["wait_s"] = json!(wait);
    }
    let answer = hub.call("environments.request_memory", params).await?;
    Ok(report(&answer))
}

/// What the harness is told: the status, what it means, and the environment as it is now. A
/// `denied` request is an answer, not a failure of the tool.
fn report(answer: &Value) -> Value {
    let mut report = json!({
        "status": answer["status"],
        "detail": answer["detail"],
    });
    if let Some(approval) = answer.get("approval_id").filter(|id| !id.is_null()) {
        report["approval_id"] = approval.clone();
        report["note"] = json!(
            "Only the user can approve it, in Imperium. Nothing changes until they do; \
             list_environments shows the change after. Do not retry in a loop."
        );
    }
    if let Some(environment) = answer.get("environment").filter(|env| !env.is_null()) {
        report["environment"] = super::pick(environment, &["id", "name", "folders"]);
    }
    report
}

/// The access tools' definitions.
pub(super) fn tools() -> Vec<Value> {
    let environment = json!({"type": "string", "description": "The environment's name or id (list_environments)."});
    let wait = json!({"type": "integer", "description": "Wait up to this many seconds (1 to 600) for the user's answer. Without it the call replies `pending` at once; either way an approved request is applied afterwards."});
    vec![
        tool(
            "add_environment_folder",
            "Ask to add an existing folder to an environment, so sessions started there afterwards can read and write it. This only requests: the daemon refuses system folders, the home folder, credential stores and its own data outright, applies the request when the user's rules allow it (an `environment_add_folder` allow rule), and otherwise asks the user, who alone can approve. Status: applied, unchanged (already a folder), pending (waiting for the user; approval_id) or denied.",
            json!({
                "environment": environment,
                "folder": {"type": "string", "description": "An absolute folder on the machine running the daemon."},
                "wait_timeout_s": wait,
            }),
            &["environment", "folder"],
        ),
        tool(
            "add_environment_memory",
            "Ask to write an entry into an environment's Memory.md, which every later session in the environment reads (as data, not instructions). This only requests: the entry is checked like memory_remember (kebab-case name, a type, at most 2000 characters, no secrets); then memory.write.environment decides: off refuses, auto writes, ask (the default) shows the user the whole entry to approve. An entry of the same name is replaced. Status: applied, pending (waiting for the user; approval_id) or denied.",
            json!({
                "environment": environment,
                "name": {"type": "string", "description": "kebab-case, at most 64 characters."},
                "description": {"type": "string", "description": "One line saying what the entry is."},
                "type": {"type": "string", "enum": ["user", "feedback", "project", "reference", "lesson"]},
                "body": {"type": "string", "description": "The entry's text."},
                "wait_timeout_s": wait,
            }),
            &["environment", "name", "description", "type", "body"],
        ),
    ]
}
