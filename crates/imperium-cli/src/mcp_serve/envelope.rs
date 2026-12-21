//! The MCP boundary for starting a session with a local operator's approval reference.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::{Hub, profile, worktree};

pub(super) struct Request<'a> {
    approval_id: &'a str,
    project_dir: &'a str,
}

impl<'a> Request<'a> {
    /// Parses the opt-in reference before any daemon calls. An invalid opt-in fails closed.
    pub(super) fn from_args(args: &'a Value) -> Result<Option<Self>, String> {
        let Some(approval) = args.get("permission_envelope") else {
            return Ok(None);
        };
        let approval_id = approval
            .as_str()
            .filter(|id| !id.trim().is_empty())
            .ok_or("permission_envelope must be a local operator's approval reference string")?;
        let project_dir = args["project_dir"]
            .as_str()
            .filter(|dir| Path::new(dir).is_absolute())
            .ok_or("permission_envelope requires an explicit absolute project_dir")?;
        if let Some(field) = [
            "environment",
            "subfolder",
            "worktree",
            "read_only",
            "model",
            "caller_key",
        ]
        .into_iter()
        .find(|field| args.get(*field).is_some())
        {
            return Err(format!("{field} cannot be set with permission_envelope"));
        }
        if ["profile", "harness"]
            .into_iter()
            .filter_map(|field| args.get(field))
            .any(|profile| profile.as_str() != Some("native"))
        {
            return Err("permission_envelope requires the native profile".into());
        }
        Ok(Some(Self {
            approval_id,
            project_dir,
        }))
    }

    /// Requests one native session and requires affirmative proof of its binding and workspace.
    pub(super) async fn create(self, hub: &Hub) -> Result<(profile::Created, String), String> {
        if hub.server {
            return Err("permission_envelope requires a local user daemon".into());
        }
        let approved = canonical_directory(self.project_dir)
            .ok_or("the approved project_dir must be an existing absolute folder")?;
        // The hub does not replay session.create after a lost connection. The daemon may have
        // consumed the approval, so a transport failure cannot trigger any fallback or prompt.
        let reply = hub
            .call(
                "session.create",
                json!({
                    "project_dir": self.project_dir,
                    "temporary_environment": true,
                    "permission_envelope_ref": self.approval_id,
                    "worktree": false,
                    "harness": "native",
                    "release_on_idle": true,
                }),
            )
            .await
            .map_err(|_| {
                "the daemon did not confirm the approved session; discard the approval reference and let it expire"
            })?;
        let session_id = nonblank(&reply["session_id"])
            .ok_or("the daemon did not return a session id for the approved session")?;
        let binding = binding_id(&reply).filter(|id| *id != self.approval_id);
        let Some(binding) = binding.filter(|_| matches_workspace(&reply, &approved)) else {
            let error = "the daemon did not confirm the approved workspace and permission envelope";
            return Err(match worktree::discard(hub, session_id).await {
                Ok(()) => error.into(),
                Err(_) => format!("{error}; the new session could not be archived"),
            });
        };

        let binding = binding.to_string();
        Ok((
            profile::Created {
                reply,
                profile: "native".into(),
                note: None,
            },
            binding,
        ))
    }
}

fn nonblank(value: &Value) -> Option<&str> {
    value.as_str().filter(|text| !text.trim().is_empty())
}

fn binding_id(reply: &Value) -> Option<&str> {
    if !reply["caller_key"].is_null() {
        return None;
    }
    nonblank(&reply["permission_envelope_id"])
}

fn canonical_directory(dir: &str) -> Option<PathBuf> {
    let dir = Path::new(dir);
    if !dir.is_absolute() {
        return None;
    }
    dir.canonicalize().ok().filter(|path| path.is_dir())
}

fn matches_workspace(reply: &Value, approved: &Path) -> bool {
    let Some([folder]) = reply["folders"].as_array().map(Vec::as_slice) else {
        return false;
    };
    reply["worktrees"].as_array().is_some_and(Vec::is_empty)
        && folder.as_str().and_then(canonical_directory).as_deref() == Some(approved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_omitted_envelope_uses_ordinary_start() {
        assert!(
            Request::from_args(&json!({"model": "test"}))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn malformed_opt_in_cannot_fall_back_to_an_ordinary_start() {
        for value in [Value::Null, json!({}), json!(""), json!("  ")] {
            assert!(Request::from_args(&json!({"permission_envelope": value})).is_err());
        }
        assert!(
            Request::from_args(&json!({
                "permission_envelope": "approval",
                "project_dir": "relative",
            }))
            .is_err()
        );
    }

    #[test]
    fn approved_start_cannot_request_an_override() {
        let dir = std::env::temp_dir();
        let args = json!({
            "permission_envelope": "approval",
            "project_dir": dir,
            "profile": "native",
        });
        assert!(Request::from_args(&args).unwrap().is_some());
        for (field, value) in [
            ("environment", json!("")),
            ("model", json!(null)),
            ("read_only", json!(false)),
            ("worktree", json!(false)),
            ("subfolder", json!("src")),
            ("caller_key", json!(true)),
            ("harness", json!("emperor")),
        ] {
            let mut conflicting = args.clone();
            conflicting[field] = value;
            assert!(Request::from_args(&conflicting).is_err(), "{field}");
        }
    }

    #[test]
    fn binding_requires_an_audit_id_and_no_caller_key() {
        for invalid in [
            json!({}),
            json!({"permission_envelope_id": " "}),
            json!({"permission_envelope_id": 42}),
            json!({"permission_envelope_id": "audit", "caller_key": ""}),
        ] {
            assert_eq!(binding_id(&invalid), None);
        }
        assert_eq!(
            binding_id(&json!({"permission_envelope_id": "audit"})),
            Some("audit")
        );
    }
}
