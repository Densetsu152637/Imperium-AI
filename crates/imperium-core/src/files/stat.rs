//! `files.stat`: whether files exist and what identifies them now.
//!
//! Each file is opened in the judged order ([`super::judge::open`]), so what is reported is what
//! a save of the same path would find: the same handle's size, modification time and identity,
//! and with `with_hash` the SHA-256 of its bytes (editable text only).

use std::path::Path;

use cap_std::fs::Dir;
use imperium_protocol::methods::FileStat;

use super::judge;
use super::{FilesError, read};

/// One file of a `files.stat` call; `root` and `path` are echoed.
pub(super) fn stat_one(
    dir: &Dir,
    canonical: &Path,
    names: &[&str],
    with_hash: bool,
) -> Result<FileStat, FilesError> {
    let mut stat = FileStat {
        root: 0,
        path: String::new(),
        exists: false,
        size: None,
        modified_ms: None,
        file_id: None,
        hash: None,
        folder: false,
        refusal: None,
    };
    let mut opened = match judge::open(dir, canonical, names) {
        Ok(opened) => opened,
        // The file, or a folder on its way, is not there.
        Err(FilesError::Missing) => return Ok(stat),
        // A folder is there; it has no size to report.
        Err(FilesError::NotAFile) => {
            stat.exists = true;
            stat.folder = true;
            return Ok(stat);
        }
        // Refused as a file (a mount point, a reparse point, one that cannot be opened): it is
        // there, and nothing about it is reported. The other files of the call still answer.
        Err(FilesError::Open(why)) => {
            stat.exists = true;
            stat.refusal = Some(why);
            return Ok(stat);
        }
        Err(error) => return Err(error),
    };
    let (Some(file), Some(meta)) = (opened.file.as_mut(), opened.meta.as_ref()) else {
        return Ok(stat);
    };
    stat.exists = true;
    stat.size = Some(meta.size);
    stat.modified_ms = Some(meta.modified_ms);
    stat.file_id = Some(meta.file_id.clone());
    if with_hash {
        stat.hash = read::hash_of(file)?;
    }
    Ok(stat)
}
