//! One-shot permission envelope approvals issued by the local operator.

use std::collections::{HashMap, hash_map::Entry};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use imperium_api::time::unix_ms;
use imperium_engine::validate_permission_envelope;
use imperium_protocol::methods::PermissionEnvelope;
use imperium_tools::Workspace;

use super::{CreateError, DaemonState, SessionOptions};

const MAX_PENDING_APPROVALS: usize = 128;
const APPROVAL_UNAVAILABLE: &str = "the permission envelope approval is unavailable";
const WORKSPACE_MISMATCH: &str = "the permission envelope requires its approved local workspace";

struct Approval {
    root: PathBuf,
    envelope: PermissionEnvelope,
}

/// The daemon's pending approvals, never written to disk.
#[derive(Default)]
pub(super) struct EnvelopeApprovals(Mutex<HashMap<String, Approval>>);

impl std::fmt::Debug for EnvelopeApprovals {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The store holds one-shot approval IDs and their scopes.
        f.debug_struct("EnvelopeApprovals").finish_non_exhaustive()
    }
}

impl DaemonState {
    /// Validates an operator's envelope and records it for a single claim of this directory.
    pub(crate) fn prepare_permission_envelope(
        &self,
        project_dir: &str,
        envelope: PermissionEnvelope,
    ) -> Result<String, String> {
        let root = canonical_directory(project_dir)?;
        if root.as_os_str() != Path::new(project_dir).as_os_str() {
            return Err("the permission envelope requires its canonical project directory".into());
        }
        let mut approvals = self
            .envelope_approvals
            .0
            .lock()
            .map_err(|_| APPROVAL_UNAVAILABLE)?;
        validate_permission_envelope(&envelope)?;
        let now = unix_ms();
        approvals.retain(|_, approval| approval.envelope.expires_at_ms > now);
        if approvals.len() >= MAX_PENDING_APPROVALS {
            return Err("too many pending permission envelope approvals".into());
        }

        let mut random = [0u8; 16];
        getrandom::fill(&mut random)
            .map_err(|_| "could not create a permission envelope approval")?;
        let id: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
        match approvals.entry(id.clone()) {
            Entry::Vacant(entry) => {
                entry.insert(Approval { root, envelope });
                Ok(id)
            }
            Entry::Occupied(_) => Err("could not create a permission envelope approval".into()),
        }
    }

    /// Takes an approval once for its canonical directory and returns the original binding.
    /// A successful take is final even if the session subsequently fails to start.
    pub(crate) fn claim_permission_envelope(
        &self,
        project_dir: &str,
        approval_id: &str,
    ) -> Result<(PathBuf, PermissionEnvelope), String> {
        let requested_root = canonical_directory(project_dir)?;
        let mut approvals = self
            .envelope_approvals
            .0
            .lock()
            .map_err(|_| APPROVAL_UNAVAILABLE)?;
        let now = unix_ms();
        approvals.retain(|_, approval| approval.envelope.expires_at_ms > now);
        if approvals
            .get(approval_id)
            .is_none_or(|approval| approval.root != requested_root)
        {
            return Err(APPROVAL_UNAVAILABLE.into());
        }
        let claimed = approvals.remove(approval_id).ok_or(APPROVAL_UNAVAILABLE)?;
        drop(approvals);

        validate_permission_envelope(&claimed.envelope)?;
        Ok((claimed.root, claimed.envelope))
    }
}

fn canonical_directory(project_dir: &str) -> Result<PathBuf, String> {
    let project = Path::new(project_dir);
    if !project.is_absolute() {
        return Err("the permission envelope requires an absolute project directory".into());
    }
    project
        .canonicalize()
        .ok()
        .filter(|root| root.is_dir())
        .ok_or_else(|| "the permission envelope requires an existing project directory".into())
}

/// Checks the effective workspace before the bound envelope reaches the engine.
pub(super) fn check_envelope_workspace(
    options: &SessionOptions,
    workspace: &Workspace,
) -> Result<(), CreateError> {
    let Some(root) = options.permission_envelope_root.as_deref() else {
        return Ok(());
    };
    if options.runtime.is_remote()
        || options.resume_id.is_some()
        || options.worktree
        || !options.worktrees.is_empty()
        || options.subfolder.is_some()
        || !options.folders.is_empty()
        || workspace.runtime().is_some()
        || workspace.roots() != [root]
        || workspace.root().canonicalize().ok().as_deref() != Some(root)
    {
        return Err(CreateError::Runtime(WORKSPACE_MISMATCH.into()));
    }
    let envelope = options
        .permission_envelope
        .as_ref()
        .ok_or_else(|| CreateError::Runtime(APPROVAL_UNAVAILABLE.into()))?;
    validate_permission_envelope(envelope).map_err(CreateError::Runtime)
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Barrier};
    use std::thread;

    use imperium_config::{Config, Layer, Paths};
    use imperium_protocol::methods::EnvironmentRuntime;
    use imperium_tools::Sandbox;
    use tempfile::tempdir;

    use super::*;

    fn daemon(home: &Path) -> Arc<DaemonState> {
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        DaemonState::new(Paths::under(home), settings, None)
    }

    fn approval() -> PermissionEnvelope {
        PermissionEnvelope {
            paths: vec!["report.md".into()],
            commands: vec!["git status".into()],
            git_actions: vec!["status".into()],
            expires_at_ms: unix_ms() + 60_000,
        }
    }

    #[test]
    fn an_approval_has_one_winner_and_returns_its_frozen_payload() {
        let home = tempdir().unwrap();
        let project = tempdir().unwrap();
        let state = daemon(home.path());
        let canonical = project.path().canonicalize().unwrap();
        let project_dir = canonical.to_str().unwrap();
        let envelope = approval();
        let id = state
            .prepare_permission_envelope(project_dir, envelope.clone())
            .unwrap();
        let barrier = Barrier::new(2);
        let claim = || {
            barrier.wait();
            state.claim_permission_envelope(project_dir, &id)
        };
        let (first, second) = thread::scope(|scope| {
            let first = scope.spawn(claim);
            let second = scope.spawn(claim);
            (first.join().unwrap(), second.join().unwrap())
        });

        assert_ne!(first.is_ok(), second.is_ok());
        assert_eq!(first.or(second).unwrap(), (canonical.clone(), envelope));
        assert!(state.claim_permission_envelope(project_dir, &id).is_err());
    }

    #[test]
    fn an_approval_is_local_to_its_daemon_and_directory() {
        let home = tempdir().unwrap();
        let other_home = tempdir().unwrap();
        let project = tempdir().unwrap();
        let other = tempdir().unwrap();
        let state = daemon(home.path());
        let canonical = project.path().canonicalize().unwrap();
        let project_dir = canonical.to_str().unwrap();
        let id = state
            .prepare_permission_envelope(project_dir, approval())
            .unwrap();
        assert!(
            daemon(other_home.path())
                .claim_permission_envelope(project_dir, &id)
                .is_err()
        );
        assert!(
            state
                .claim_permission_envelope(other.path().to_str().unwrap(), &id)
                .is_err()
        );
        assert!(state.claim_permission_envelope(project_dir, &id).is_ok());
    }

    #[test]
    fn an_expired_approval_cannot_be_prepared_or_claimed() {
        let home = tempdir().unwrap();
        let project = tempdir().unwrap();
        let state = daemon(home.path());
        let canonical = project.path().canonicalize().unwrap();
        let project_dir = canonical.to_str().unwrap();
        let expired = PermissionEnvelope {
            expires_at_ms: 0,
            ..approval()
        };
        assert!(
            state
                .prepare_permission_envelope(project_dir, expired.clone())
                .is_err()
        );
        let id = state
            .prepare_permission_envelope(project_dir, approval())
            .unwrap();
        state
            .envelope_approvals
            .0
            .lock()
            .unwrap()
            .get_mut(&id)
            .unwrap()
            .envelope = expired;
        assert!(state.claim_permission_envelope(project_dir, &id).is_err());
    }

    #[test]
    fn an_approval_cannot_outlast_the_maximum_lifetime() {
        const DAY_MS: u64 = 24 * 60 * 60 * 1000;
        let home = tempdir().unwrap();
        let project = tempdir().unwrap();
        let state = daemon(home.path());
        let canonical = project.path().canonicalize().unwrap();
        let project_dir = canonical.to_str().unwrap();
        let lasting = |lifetime_ms: u64| PermissionEnvelope {
            expires_at_ms: unix_ms() + lifetime_ms,
            ..approval()
        };

        assert!(
            state
                .prepare_permission_envelope(project_dir, lasting(DAY_MS + 60_000))
                .is_err()
        );
        let id = state
            .prepare_permission_envelope(project_dir, lasting(DAY_MS - 60_000))
            .unwrap();
        assert!(!format!("{:?}", state.envelope_approvals).contains(&id));
    }

    #[test]
    fn preparing_an_approval_at_capacity_preserves_existing_approvals() {
        let home = tempdir().unwrap();
        let project = tempdir().unwrap();
        let state = daemon(home.path());
        let canonical = project.path().canonicalize().unwrap();
        let project_dir = canonical.to_str().unwrap();
        let ids: Vec<_> = (0..MAX_PENDING_APPROVALS)
            .map(|_| {
                state
                    .prepare_permission_envelope(project_dir, approval())
                    .unwrap()
            })
            .collect();

        assert!(
            state
                .prepare_permission_envelope(project_dir, approval())
                .is_err()
        );
        assert!(
            state
                .claim_permission_envelope(project_dir, &ids[0])
                .is_ok()
        );
        assert!(
            state
                .prepare_permission_envelope(project_dir, approval())
                .is_ok()
        );
    }

    #[test]
    fn prepare_requires_an_existing_canonical_directory() {
        let home = tempdir().unwrap();
        let project = tempdir().unwrap();
        let state = daemon(home.path());
        let canonical = project.path().canonicalize().unwrap();
        let mut another_spelling = canonical.as_os_str().to_os_string();
        another_spelling.push(std::path::MAIN_SEPARATOR_STR);
        another_spelling.push(".");
        let another_spelling = PathBuf::from(another_spelling);
        let missing = canonical.join("missing");
        let file = canonical.join("report.md");
        std::fs::write(&file, "").unwrap();

        for path in [Path::new("relative"), &another_spelling, &missing, &file] {
            assert!(
                state
                    .prepare_permission_envelope(path.to_str().unwrap(), approval())
                    .is_err()
            );
        }
        assert!(
            state
                .prepare_permission_envelope(canonical.to_str().unwrap(), approval())
                .is_ok()
        );
    }

    #[test]
    fn a_local_container_keeps_the_approved_workspace() {
        let project = tempdir().unwrap();
        let root = project.path().canonicalize().unwrap();
        let image = "test-image".to_string();
        let workspace = Workspace::new(&root)
            .unwrap()
            .with_sandbox(Sandbox::Container {
                runtime: "docker".into(),
                image: image.clone(),
                network: false,
            });
        let local = SessionOptions {
            runtime: EnvironmentRuntime::Docker {
                image: image.clone(),
                container: None,
            },
            permission_envelope: Some(approval()),
            permission_envelope_root: Some(root),
            ..SessionOptions::default()
        };
        assert!(check_envelope_workspace(&local, &workspace).is_ok());

        let remote = SessionOptions {
            runtime: EnvironmentRuntime::Docker {
                image,
                container: Some("running-container".into()),
            },
            ..local
        };
        assert!(check_envelope_workspace(&remote, &workspace).is_err());
    }

    #[test]
    fn the_bound_workspace_must_have_only_the_approved_local_root() {
        let project = tempdir().unwrap();
        let other = tempdir().unwrap();
        let root = project.path().canonicalize().unwrap();
        let workspace = Workspace::new(&root).unwrap();
        let options = SessionOptions {
            permission_envelope: Some(approval()),
            permission_envelope_root: Some(root),
            ..SessionOptions::default()
        };
        assert!(check_envelope_workspace(&options, &workspace).is_ok());
        assert!(
            check_envelope_workspace(&options, &Workspace::new(other.path()).unwrap()).is_err()
        );
        let extra = workspace.clone().with_folders([other.path()]).unwrap();
        assert!(check_envelope_workspace(&options, &extra).is_err());
        let nonlocal = SessionOptions {
            runtime: EnvironmentRuntime::Ssh {
                host: "remote".into(),
            },
            ..options
        };
        assert!(check_envelope_workspace(&nonlocal, &workspace).is_err());
    }
}
