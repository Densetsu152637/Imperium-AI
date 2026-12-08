use std::{io, path::PathBuf};

use crate::ProbeReason;

/// Why a sandbox step failed or was refused.
#[derive(Debug, thiserror::Error)]
pub enum SandboxError {
    /// `--workspace` is a place a throwaway copy must never be made from.
    #[error("the workspace {path} is refused: {reason}")]
    WorkspaceRefused { path: PathBuf, reason: String },
    /// A read grant names a place the sandbox never opens.
    #[error("the read grant {path} is refused: {reason}")]
    GrantRefused { path: PathBuf, reason: String },
    /// The copy would be larger than the cap; nothing was copied.
    #[error("the workspace holds {bytes} bytes to copy, past the cap of {cap} bytes")]
    CopyTooLarge { bytes: u64, cap: u64 },
    /// `--sandbox-include-secret` takes one file, not a pattern.
    #[error("a file named for --sandbox-include-secret is not a pattern: {0}")]
    IncludeSecretPattern(String),
    /// `--sandbox-include-secret` names a file outside the workspace.
    #[error("{0} is not inside the workspace")]
    IncludeSecretOutside(PathBuf),
    /// An environment variable the sandbox never passes on.
    #[error("the environment variable {name} is refused: {reason}")]
    EnvRefused { name: String, reason: String },
    /// A path the walk met cannot be handled (too deep, for example).
    #[error("{0}")]
    Unsupported(String),
    /// The caller's folder is not inside the workspace, or similar misuse.
    #[error("{0}")]
    Invalid(String),
    /// The backend cannot confine a command here.
    #[error("no sandbox backend is available: {0}")]
    Unavailable(ProbeReason),
    /// A file-system call failed.
    #[error("{context}: {source}")]
    Io {
        context: String,
        #[source]
        source: io::Error,
    },
}

impl SandboxError {
    pub(crate) fn io(context: impl Into<String>, source: io::Error) -> Self {
        Self::Io {
            context: context.into(),
            source,
        }
    }
}
