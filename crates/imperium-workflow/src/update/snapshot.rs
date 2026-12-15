//! Reading a pack's folder into a [`Snapshot`] and hashing it.

use std::collections::BTreeMap;
use std::path::Path;

use imperium_api::encoding::hex;
use sha2::{Digest, Sha256};

use super::{MAX_FILE_BYTES, MAX_FILES, MAX_TOTAL_BYTES, UpdateError, io};

/// The files of a pack, by path relative to its folder (always `/`-separated).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub(super) files: BTreeMap<String, Vec<u8>>,
    /// Entries left out: symbolic links and other files that are not regular files.
    pub skipped: Vec<String>,
}

impl Snapshot {
    /// Builds a snapshot from `(path, content)` pairs.
    pub fn from_files<P: Into<String>, C: Into<Vec<u8>>>(
        files: impl IntoIterator<Item = (P, C)>,
    ) -> Self {
        Snapshot {
            files: files
                .into_iter()
                .map(|(path, content)| (path.into(), content.into()))
                .collect(),
            skipped: Vec::new(),
        }
    }

    /// Reads every regular file under `root`, leaving out `.git`, symbolic links and anything
    /// else that is not a regular file (listed in [`Snapshot::skipped`]), within the size limits.
    pub fn read(root: &Path) -> Result<Self, UpdateError> {
        let mut snapshot = Snapshot::default();
        let mut total = 0u64;
        read_dir(root, "", &mut snapshot, &mut total, false)?;
        Ok(snapshot)
    }

    /// Reads a folder the user's sessions would load from: anything that is not a regular
    /// file (a link, which the hash would not cover, or a `.git` folder) fails the read, so a
    /// folder that verifies holds exactly the files that were hashed.
    pub fn read_verified(root: &Path) -> Result<Self, UpdateError> {
        let mut snapshot = Snapshot::default();
        let mut total = 0u64;
        read_dir(root, "", &mut snapshot, &mut total, true)?;
        Ok(snapshot)
    }

    /// The files by path, with their content.
    pub fn files(&self) -> &BTreeMap<String, Vec<u8>> {
        &self.files
    }

    /// Whether the snapshot holds no files.
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// The SHA-256 of the pack: every path and the hash of its content, in path order. It
    /// covers nothing else, so it is the same wherever the files came from.
    pub fn hash(&self) -> String {
        let mut hasher = Sha256::new();
        for (path, content) in &self.files {
            hasher.update(path.as_bytes());
            hasher.update(b"\0");
            hasher.update(hex(&Sha256::digest(content)).as_bytes());
            hasher.update(b"\n");
        }
        hex(&hasher.finalize())
    }

    /// Writes the files under `dest`, creating it.
    pub fn write(&self, dest: &Path) -> Result<(), UpdateError> {
        std::fs::create_dir_all(dest).map_err(io(dest))?;
        for (path, content) in &self.files {
            let target = dest.join(path);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(io(parent))?;
            }
            std::fs::write(&target, content).map_err(io(&target))?;
        }
        Ok(())
    }
}

fn read_dir(
    dir: &Path,
    prefix: &str,
    snapshot: &mut Snapshot,
    total: &mut u64,
    strict: bool,
) -> Result<(), UpdateError> {
    let entries = std::fs::read_dir(dir).map_err(io(dir))?;
    for entry in entries {
        let entry = entry.map_err(io(dir))?;
        let full = entry.path();
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            return Err(UpdateError::Invalid(format!(
                "a file name in the pack is not valid text: {}",
                full.display()
            )));
        };
        if name == ".git" {
            if strict {
                return Err(UpdateError::Invalid(format!(
                    "{} holds a .git entry, which a pinned pack never has",
                    dir.display()
                )));
            }
            continue;
        }
        let path = if prefix.is_empty() {
            name.to_string()
        } else {
            format!("{prefix}/{name}")
        };
        let kind = entry.file_type().map_err(io(&full))?;
        if kind.is_dir() {
            read_dir(&full, &path, snapshot, total, strict)?;
        } else if !kind.is_file() {
            if strict {
                return Err(UpdateError::Invalid(format!(
                    "{path} is a link or special file, which a pinned pack never has"
                )));
            }
            snapshot.skipped.push(path);
        } else {
            let size = entry.metadata().map_err(io(&full))?.len();
            *total += size;
            if size > MAX_FILE_BYTES
                || *total > MAX_TOTAL_BYTES
                || snapshot.files.len() >= MAX_FILES
            {
                return Err(UpdateError::Invalid(format!(
                    "the pack is too large ({path}): at most {MAX_FILES} files, {} MiB each and {} MiB in all",
                    MAX_FILE_BYTES / (1024 * 1024),
                    MAX_TOTAL_BYTES / (1024 * 1024)
                )));
            }
            let content = std::fs::read(&full).map_err(io(&full))?;
            snapshot.files.insert(path, content);
        }
    }
    Ok(())
}
