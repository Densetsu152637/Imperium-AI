//! The pieces joined: a checked workspace copied into a fresh run, and, at the end, extraction,
//! the optional apply and diff, and the run's discard.

use std::path::PathBuf;

use crate::{
    ApplyOptions, ApplyReport, CopyOptions, CopyReport, ExtractOptions, Extraction, HostPaths, Run,
    RunRoot, SandboxError, apply, check_read_grant, check_workspace, copy_workspace, diff, extract,
};

/// What a run starts from.
pub struct PrepareOptions {
    pub host: HostPaths,
    /// `--workspace`.
    pub workspace: PathBuf,
    pub root: RunRoot,
    pub copy: CopyOptions,
    /// Read-only grants, each checked against the floor.
    pub read_grants: Vec<PathBuf>,
}

/// A run with its workspace copied in.
pub struct Prepared {
    pub run: Run,
    /// The caller's workspace, canonical.
    pub workspace: PathBuf,
    pub copy: CopyReport,
    /// The read grants, canonical.
    pub read_grants: Vec<PathBuf>,
}

/// Checks the workspace and the grants, makes a run folder and copies the workspace into it,
/// refusing before anything is copied when the workspace is a place it must not be, or too big.
/// The run folder is removed again if any step fails.
///
/// # Errors
///
/// A refused workspace or grant, a copy past its cap, or an I/O error.
pub fn prepare(options: &PrepareOptions) -> Result<Prepared, SandboxError> {
    let workspace = check_workspace(&options.host, &options.workspace)?;
    let read_grants = options
        .read_grants
        .iter()
        .map(|grant| check_read_grant(&options.host, grant))
        .collect::<Result<Vec<_>, _>>()?;
    let run = Run::create(&options.root)?;
    let copy = copy_workspace(&workspace, &run.paths().workspace, &options.copy)?;
    run.write_manifest(&copy.manifest)?;
    Ok(Prepared {
        run,
        workspace,
        copy,
        read_grants,
    })
}

/// What happens at the end of a run.
#[derive(Clone, Default)]
pub struct FinishOptions {
    /// Write the copy's changes back onto the workspace.
    pub apply: bool,
    /// Also render the unified diff.
    pub diff: bool,
    pub extract: ExtractOptions,
    pub apply_options: ApplyOptions,
}

/// What the run changed, and what was done with it.
#[derive(Clone, Debug)]
pub struct Finished {
    pub extraction: Extraction,
    /// Present when `apply` was asked for.
    pub applied: Option<ApplyReport>,
    /// Present when `diff` was asked for.
    pub diff: Option<String>,
}

impl Prepared {
    /// Extracts the copy's changes (the sandboxed tree must be gone), applies or diffs them as
    /// asked, then deletes the run folder.
    ///
    /// # Errors
    ///
    /// An I/O error; the run folder is removed either way.
    pub fn finish(self, options: &FinishOptions) -> Result<Finished, SandboxError> {
        let copy_root = self.run.paths().workspace.clone();
        let extraction = extract(&copy_root, &self.copy.manifest, &options.extract)?;
        let applied = if options.apply {
            Some(apply(
                &self.workspace,
                &copy_root,
                &self.copy.manifest,
                &extraction,
                &options.apply_options,
            )?)
        } else {
            None
        };
        let diff = if options.diff {
            Some(diff(&self.workspace, &copy_root, &extraction)?)
        } else {
            None
        };
        self.run.discard()?;
        Ok(Finished {
            extraction,
            applied,
            diff,
        })
    }
}
