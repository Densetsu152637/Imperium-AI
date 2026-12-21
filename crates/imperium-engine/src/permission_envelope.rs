//! Per-session, explicit approvals evaluated after the normal permission judgement.

use std::path::{Path, PathBuf};

use imperium_policy::auto_scope::{self, Folders, Scope};
use imperium_policy::permissions::Target;
use imperium_policy::rules::{Dialect, analyse};
use imperium_protocol::methods::PermissionEnvelope;
use imperium_tools::{Invocation, Sandbox, Workspace};

/// Rejects an expired or malformed permission envelope before a session is created.
pub fn validate_permission_envelope(envelope: &PermissionEnvelope) -> Result<(), String> {
    envelope.validate(imperium_api::time::unix_ms())
}

#[derive(Debug)]
pub(crate) struct BoundEnvelope {
    root: PathBuf,
    paths: Vec<(PathBuf, bool)>,
    spec: PermissionEnvelope,
}

impl BoundEnvelope {
    pub(crate) fn new(
        spec: PermissionEnvelope,
        workspace: &Workspace,
        approved_root: Option<&Path>,
    ) -> Option<Self> {
        if workspace.runtime().is_some() || validate_permission_envelope(&spec).is_err() {
            return None;
        }
        let root = workspace.root().canonicalize().ok()?;
        if approved_root.is_some_and(|approved| approved != root.as_path()) {
            return None;
        }
        let paths = spec
            .paths
            .iter()
            .map(|path| (root.join(path.trim_end_matches('/')), path.ends_with('/')))
            .collect();
        Some(Self { root, paths, spec })
    }

    pub(crate) fn expires_at_ms(&self) -> u64 {
        self.spec.expires_at_ms
    }

    pub(crate) fn permits(
        &self,
        workspace: &Workspace,
        invocation: &Invocation,
        target: &Target,
    ) -> bool {
        if imperium_api::time::unix_ms() >= self.expires_at_ms()
            || workspace.runtime().is_some()
            || workspace.root().canonicalize().ok().as_ref() != Some(&self.root)
        {
            return false;
        }
        let root = Path::new(&self.root);
        let scope = Scope {
            folders: Folders::new([root], true),
            cwd: self.root.clone(),
            home: None,
            local: true,
        };
        match (invocation, target) {
            (
                Invocation::ReadFile { .. }
                | Invocation::WriteFile { .. }
                | Invocation::EditFile { .. },
                Target::Path { absolute, .. },
            ) => {
                let reads = matches!(invocation, Invocation::ReadFile { .. });
                let path = if reads {
                    workspace.resolve(absolute)
                } else {
                    workspace.resolve_writable(absolute)
                };
                let Ok(path) = path else {
                    return false;
                };
                let inside = self.paths.iter().any(|(scope, subtree)| {
                    path == *scope || (*subtree && path.starts_with(scope))
                });
                inside && auto_scope::screen(target, reads, &scope).is_ok()
            }
            (
                Invocation::RunCommand {
                    background: false,
                    ..
                },
                Target::Command(command),
            ) => {
                // An exact command can still run code from the checkout. Its sandbox must
                // isolate writes and block networking, and must run in this envelope's root.
                matches!(
                    workspace.sandbox(),
                    Sandbox::Os { network: false } | Sandbox::Container { network: false, .. }
                ) && workspace.command_roots() == [self.root.clone()]
                    && !workspace.grants().iter().any(|grant| {
                        grant.writable && workspace.scratch() != Some(grant.path.as_path())
                    })
                    && self.spec.commands.contains(command)
                    && self.permits_command(command)
                    && auto_scope::screen(target, false, &scope).is_ok()
            }
            _ => false,
        }
    }

    fn permits_command(&self, line: &str) -> bool {
        let dialect = if cfg!(windows) {
            Dialect::Cmd
        } else {
            Dialect::Posix
        };
        let analysis = analyse(line, dialect);
        let [part] = analysis.parts.as_slice() else {
            return false;
        };
        if !analysis.parseable
            || !analysis.redirects.is_empty()
            || part.dynamic
            || part.embedded
            || !part.assigned.is_empty()
        {
            return false;
        }
        let Some(program) = part.core.first() else {
            return false;
        };
        if !program
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
            || line.split_whitespace().next() != Some(program)
        {
            return false;
        }
        if program.eq_ignore_ascii_case("git") || program.eq_ignore_ascii_case("git.exe") {
            let Some(action) = part.core.get(1) else {
                return false;
            };
            return self.spec.git_actions.contains(action);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_envelope_binds_only_to_the_frozen_root_when_supplied() {
        let approved = tempfile::tempdir().unwrap();
        let approved_root = approved.path().canonicalize().unwrap();
        let other = tempfile::tempdir().unwrap();
        let other_workspace = Workspace::new(other.path()).unwrap();
        let approved_workspace = Workspace::new(approved.path()).unwrap();
        let spec = PermissionEnvelope {
            paths: vec!["report.md".into()],
            commands: Vec::new(),
            git_actions: Vec::new(),
            expires_at_ms: imperium_api::time::unix_ms() + 60_000,
        };

        assert!(BoundEnvelope::new(spec.clone(), &other_workspace, Some(&approved_root)).is_none());
        assert!(BoundEnvelope::new(spec, &approved_workspace, Some(&approved_root)).is_some());
    }

    #[test]
    fn expiration_is_checked_again_when_a_tool_asks() {
        let directory = tempfile::tempdir().unwrap();
        let workspace = Workspace::new(directory.path()).unwrap();
        let mut envelope = BoundEnvelope::new(
            PermissionEnvelope {
                paths: vec!["report.md".into()],
                commands: Vec::new(),
                git_actions: Vec::new(),
                expires_at_ms: imperium_api::time::unix_ms() + 60_000,
            },
            &workspace,
            None,
        )
        .unwrap();
        let path = "report.md";
        let invocation = Invocation::WriteFile {
            path: path.into(),
            content: "Report".into(),
        };
        let target = workspace.rule_target(path);
        assert!(envelope.permits(&workspace, &invocation, &target));
        envelope.spec.expires_at_ms = 1;
        assert!(!envelope.permits(&workspace, &invocation, &target));
    }
}
