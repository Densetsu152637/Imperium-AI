//! Filesystem access for an explicitly selected local workflow pack.

use std::fs::{self, Metadata};
use std::io;
use std::path::{Component, Path, PathBuf};

use super::{MANIFEST, PackError, Tree};

/// The root has already been canonicalized.
pub(super) struct ScopedFolder<'a>(pub(super) &'a Path);

impl ScopedFolder<'_> {
    /// Agent discovery reads definitions by path, so deny links before handing it this folder.
    pub(super) fn validate_agents(&self) -> Result<(), PackError> {
        let agents = self.0.join("agents");
        match fs::symlink_metadata(&agents) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(scoped_error(&agents, error)),
            Ok(metadata) if linked(&metadata) || !metadata.is_dir() => {
                return Err(scoped_error(
                    &agents,
                    "agents must be an ordinary directory",
                ));
            }
            Ok(_) => {}
        }

        let mut pending = vec![agents];
        while let Some(directory) = pending.pop() {
            let entries =
                fs::read_dir(&directory).map_err(|error| scoped_error(&directory, error))?;
            for entry in entries {
                let entry = entry.map_err(|error| scoped_error(&directory, error))?;
                let path = entry.path();
                let metadata =
                    fs::symlink_metadata(&path).map_err(|error| scoped_error(&path, error))?;
                if linked(&metadata) {
                    return Err(scoped_error(&path, "agent discovery does not allow links"));
                }
                if metadata.is_dir() {
                    pending.push(path);
                }
            }
        }
        Ok(())
    }

    fn resolve(&self, path: &str) -> Option<PathBuf> {
        let relative = Path::new(path);
        if relative
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
        {
            return None;
        }
        let canonical = fs::canonicalize(self.0.join(relative)).ok()?;
        canonical.starts_with(self.0).then_some(canonical)
    }
}

impl Tree for ScopedFolder<'_> {
    fn read(&self, path: &str) -> Option<String> {
        let file = self.resolve(path)?;
        if !file.is_file() {
            return None;
        }
        fs::read_to_string(file).ok()
    }

    fn manifest(&self, root: &Path) -> Result<Option<String>, PackError> {
        let manifest = root.join(MANIFEST);
        match fs::symlink_metadata(&manifest) {
            Ok(_) => self.read(MANIFEST).map(Some).ok_or_else(|| {
                scoped_error(
                    &manifest,
                    "manifest must be a readable UTF-8 file inside the pack",
                )
            }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(scoped_error(&manifest, error)),
        }
    }

    fn is_file(&self, path: &str) -> bool {
        self.resolve(path).is_some_and(|file| file.is_file())
    }

    fn children(&self, dir: &str) -> Vec<String> {
        let Some(directory) = self.resolve(dir) else {
            return Vec::new();
        };
        let mut names = fs::read_dir(directory)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let canonical = fs::canonicalize(entry.path()).ok()?;
                if !canonical.starts_with(self.0) {
                    return None;
                }
                entry.file_name().into_string().ok()
            })
            .collect::<Vec<_>>();
        names.sort();
        names
    }
}

fn scoped_error(path: &Path, error: impl ToString) -> PackError {
    PackError::Manifest(path.display().to_string(), error.to_string())
}

#[cfg(not(windows))]
fn linked(metadata: &Metadata) -> bool {
    metadata.file_type().is_symlink()
}

#[cfg(windows)]
fn linked(metadata: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;

    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}
