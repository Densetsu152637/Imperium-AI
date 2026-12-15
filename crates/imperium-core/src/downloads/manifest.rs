//! The record of finished downloads in the data folder.

use super::*;

/// One finished download, as the manifest records it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Downloaded {
    /// `<runtime>:<id>`, as the job named it.
    pub(super) model: String,
    pub(super) repo: String,
    pub(super) variant: String,
    /// The folder the files went in.
    pub(super) dir: String,
    /// Paths relative to `dir`, as the repository names them.
    pub(super) files: Vec<String>,
    pub(super) size_bytes: u64,
}

impl Downloads {
    pub(super) fn manifest_path(state: &DaemonState) -> std::path::PathBuf {
        state.data_dir().join(MANIFEST)
    }

    /// The finished downloads recorded; none when the record is missing or unreadable.
    pub(super) fn recorded(&self, state: &DaemonState) -> Vec<Downloaded> {
        let _held = self.manifest.lock().unwrap_or_else(PoisonError::into_inner);
        read_manifest(&Self::manifest_path(state))
    }

    /// Adds a finished download to the record, replacing an older record of the same model.
    pub(super) fn record(&self, state: &DaemonState, entry: Downloaded) -> std::io::Result<()> {
        let _held = self.manifest.lock().unwrap_or_else(PoisonError::into_inner);
        let path = Self::manifest_path(state);
        let mut all = read_manifest(&path);
        all.retain(|old| !(old.model == entry.model && old.dir == entry.dir));
        all.push(entry);
        write_manifest(&path, &all)
    }

    /// Drops a model's record.
    pub(super) fn forget(&self, state: &DaemonState, entry: &Downloaded) -> std::io::Result<()> {
        let _held = self.manifest.lock().unwrap_or_else(PoisonError::into_inner);
        let path = Self::manifest_path(state);
        let mut all = read_manifest(&path);
        all.retain(|old| old != entry);
        write_manifest(&path, &all)
    }
}

pub(super) fn read_manifest(path: &std::path::Path) -> Vec<Downloaded> {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

pub(super) fn write_manifest(path: &std::path::Path, all: &[Downloaded]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text = serde_json::to_vec_pretty(all).map_err(std::io::Error::other)?;
    let staged = path.with_extension("json.tmp");
    std::fs::write(&staged, text)?;
    std::fs::rename(&staged, path)
}
