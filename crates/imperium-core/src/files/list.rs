//! Listing one folder through a held directory: names, kinds and sizes, links not followed.

use std::io;

use cap_std::fs::Dir;
use imperium_protocol::methods::{FileEntry, FileEntryKind, FilesListResult};

use super::FilesError;

/// Most entries one listing returns.
pub const MAX_ENTRIES: usize = 2000;

/// Lists the folder `names` (checked spellings; the root when empty) below `dir`: folders
/// first, then by name. A link is reported as a link, with its own metadata.
pub(super) fn list(dir: &Dir, names: &[&str]) -> Result<FilesListResult, FilesError> {
    let folder;
    let target = if names.is_empty() {
        dir
    } else {
        let relative: std::path::PathBuf = names.iter().collect();
        folder = dir
            .open_dir(&relative)
            .map_err(|error| match error.kind() {
                io::ErrorKind::NotFound => FilesError::Missing,
                io::ErrorKind::PermissionDenied if error.to_string().contains("outside") => {
                    FilesError::Outside
                }
                _ if dir.metadata(&relative).is_ok_and(|found| !found.is_dir()) => {
                    FilesError::BadPath(format!("{:?} is not a folder", names.join("/")))
                }
                _ => FilesError::Open(error.to_string()),
            })?;
        &folder
    };
    let mut entries = Vec::new();
    let mut truncated = false;
    for entry in target.entries().map_err(FilesError::Io)? {
        let entry = entry.map_err(FilesError::Io)?;
        if entries.len() == MAX_ENTRIES {
            truncated = true;
            break;
        }
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        // The entry's own metadata: a link is not followed.
        let metadata = target.symlink_metadata(&name).ok();
        let kind = match &metadata {
            Some(found) if found.file_type().is_symlink() => FileEntryKind::Link,
            Some(found) if found.is_dir() => FileEntryKind::Folder,
            Some(found) if found.is_file() => FileEntryKind::File,
            _ => FileEntryKind::Other,
        };
        let size = match (&metadata, kind) {
            (Some(found), FileEntryKind::File) => found.len(),
            _ => 0,
        };
        let modified_ms = metadata
            .as_ref()
            .and_then(|found| found.modified().ok())
            .map(cap_std::time::SystemTime::into_std)
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |since| {
                u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
            });
        entries.push(FileEntry {
            name,
            kind,
            size,
            modified_ms,
        });
    }
    entries.sort_by(|a, b| {
        (a.kind != FileEntryKind::Folder)
            .cmp(&(b.kind != FileEntryKind::Folder))
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(FilesListResult { entries, truncated })
}
