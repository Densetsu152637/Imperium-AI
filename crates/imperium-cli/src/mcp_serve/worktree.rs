//! `start_session` with `worktree: true` either starts the session on worktrees or fails with the
//! reason; it never leaves the agent in the main checkout without saying so.
//!
//! The daemon refuses a requested worktree when no folder is in a git repository. When
//! `worktrees.mode` is `off` it still starts the session on the shared folders (other clients
//! rely on that, with a warning), so this module turns that outcome into a refusal: the session
//! is stopped and removed, and the error carries the daemon's reason.

use serde_json::{Value, json};

use super::Hub;

/// Why a session that was asked to start on worktrees did not: `None` when it has one.
pub(super) fn unmet(requested: bool, created: &Value) -> Option<String> {
    if !requested {
        return None;
    }
    let none = created["worktrees"].as_array().is_none_or(Vec::is_empty);
    none.then(|| {
        let why = created["warnings"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("; ");
        let why = if why.is_empty() {
            "the daemon made no worktree for it".to_string()
        } else {
            why
        };
        format!("worktree: true was asked for but the session has no worktree ({why}); nothing was started")
    })
}

/// Stops and removes a session that was started without the worktree it was asked for.
pub(super) async fn discard(hub: &Hub, session_id: &str) {
    let _ = hub
        .call(
            "session.control",
            json!({"session_id": session_id, "action": "stop"}),
        )
        .await;
    let _ = hub
        .call(
            "session.delete",
            json!({"session_id": session_id, "remove_worktrees": false}),
        )
        .await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_requested_worktree_that_is_missing_is_refused_with_the_reason() {
        let off = json!({"worktrees": [], "warnings": ["worktrees.mode is off: shared"]});
        let reason = unmet(true, &off).unwrap();
        assert!(reason.contains("worktrees.mode is off"), "{reason}");
        assert!(unmet(true, &json!({"worktrees": [], "warnings": []})).is_some());
        assert!(unmet(true, &json!({})).is_some());
    }

    #[test]
    fn a_session_with_a_worktree_or_no_request_passes() {
        assert!(unmet(true, &json!({"worktrees": [{"path": "p"}]})).is_none());
        assert!(unmet(false, &json!({"worktrees": []})).is_none());
    }
}
