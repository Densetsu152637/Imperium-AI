//! A small operator-owned journal of paused models. The daemon owns this directory while running.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use imperium_config::{DirectorySecrets, MAX_SECRET_FILE_BYTES, SecretName};
use serde::{Deserialize, Serialize};

use super::recovery::RecoveryPause;

/// Directory relative to the App data directory for durable GPU pauses.
pub const GPU_RECOVERY_DIR: &str = "gpu-recovery";
const FILE_NAME: &str = "paused.json";
const VERSION: u32 = 1;
const MAX_MODEL_ID_BYTES: usize = 2048;

#[derive(Default)]
pub(super) enum RecoveryStorage {
    /// Isolated supervisors can run without a daemon data directory.
    #[default]
    Volatile,
    Ready(RecoveryStore),
    Unavailable,
}

impl RecoveryStorage {
    pub(super) fn save(&mut self, model: &str, pause: Option<RecoveryPause>) -> io::Result<()> {
        match self {
            Self::Volatile => Ok(()),
            Self::Ready(store) => store.save(model, pause),
            Self::Unavailable => Err(io::Error::other("the GPU recovery store is unavailable")),
        }
    }

    pub(super) fn unavailable(&self) -> bool {
        matches!(self, Self::Unavailable)
    }
}

pub(super) struct RecoveryStore {
    dir: PathBuf,
    records: BTreeMap<String, RecoveryPause>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    version: u32,
    paused: Vec<Record>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    model_id: String,
    reason: RecoveryPause,
}

impl RecoveryStore {
    pub(super) fn open(data: &Path) -> io::Result<Self> {
        let dir = prepare_gpu_recovery_dir(data)?;
        let records = read_records(&dir)?;
        Ok(Self { dir, records })
    }

    pub(super) fn records(&self) -> &BTreeMap<String, RecoveryPause> {
        &self.records
    }

    fn save(&mut self, model: &str, pause: Option<RecoveryPause>) -> io::Result<()> {
        // An operator edits the journal only while the daemon is stopped. A changed, missing
        // or corrupt file while running must never be overwritten from an older snapshot.
        if read_records(&self.dir)? != self.records {
            return Err(invalid(
                "the GPU recovery journal changed while the daemon was running",
            ));
        }
        if self.records.get(model).copied() == pause {
            return Ok(());
        }
        let mut next = self.records.clone();
        if let Some(reason) = pause {
            next.insert(model.to_owned(), reason);
        } else {
            next.remove(model);
        }
        if !valid_model_id(model) {
            return Err(invalid("the model ID cannot be stored"));
        }
        let snapshot = Snapshot {
            version: VERSION,
            paused: next
                .iter()
                .map(|(model, reason)| Record {
                    model_id: model.clone(),
                    reason: *reason,
                })
                .collect(),
        };
        let bytes = serde_json::to_vec_pretty(&snapshot).map_err(io::Error::other)?;
        if bytes.len() as u64 > MAX_SECRET_FILE_BYTES {
            return Err(invalid(
                "the GPU recovery journal has reached its size limit",
            ));
        }
        let mut temp = tempfile::NamedTempFile::new_in(&self.dir)?;
        temp.write_all(&bytes)?;
        temp.as_file().sync_all()?;
        let written = temp
            .persist(self.dir.join(FILE_NAME))
            .map_err(|error| error.error)?;
        written.sync_all()?;
        #[cfg(unix)]
        fs::File::open(&self.dir)?.sync_all()?;
        self.records = next;
        Ok(())
    }
}

/// Creates the private directory if absent and verifies it before the daemon registers its
/// sandbox guard. A link, reparse point or directory accessible to other users is refused.
pub fn prepare_gpu_recovery_dir(data: &Path) -> io::Result<PathBuf> {
    let dir = data.join(GPU_RECOVERY_DIR);
    let create = fs::DirBuilder::new();
    #[cfg(unix)]
    let create = {
        use std::os::unix::fs::DirBuilderExt;
        let mut create = create;
        create.mode(0o700);
        create
    };
    match create.create(&dir) {
        Ok(()) => {
            #[cfg(unix)]
            fs::File::open(data)?.sync_all()?;
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    validate_directory(&dir)?;
    Ok(dir)
}

fn read_records(dir: &Path) -> io::Result<BTreeMap<String, RecoveryPause>> {
    validate_directory(dir)?;
    let file = dir.join(FILE_NAME);
    match fs::symlink_metadata(&file) {
        Ok(meta) if meta.is_file() && !is_link(&meta) && private(&meta) && single_link(&meta) => {}
        Ok(_) => {
            return Err(invalid(
                "the GPU recovery journal is not a private regular file",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(error) => return Err(error),
    }
    // Reuse the bounded no-follow reader. The file name is constant, even for arbitrary model IDs.
    let name = FILE_NAME.parse::<SecretName>().map_err(io::Error::other)?;
    let text = DirectorySecrets::new(dir)
        .read(&name)
        .map_err(io::Error::other)?
        .ok_or_else(|| invalid("the GPU recovery journal disappeared or is empty"))?;
    let snapshot: Snapshot = serde_json::from_str(&text).map_err(io::Error::other)?;
    if snapshot.version != VERSION {
        return Err(invalid(
            "the GPU recovery journal has an unsupported version",
        ));
    }
    let mut records = BTreeMap::new();
    for Record { model_id, reason } in snapshot.paused {
        if !valid_model_id(&model_id) || records.insert(model_id, reason).is_some() {
            return Err(invalid(
                "the GPU recovery journal has an invalid or duplicate model ID",
            ));
        }
    }
    Ok(records)
}

fn validate_directory(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir() || is_link(&meta) || !private(&meta) {
        return Err(invalid(
            "the GPU recovery directory is not a private regular directory",
        ));
    }
    Ok(())
}

fn is_link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

#[cfg(unix)]
fn private(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o077 == 0
}

#[cfg(not(unix))]
fn private(_meta: &fs::Metadata) -> bool {
    // Inherits the existing App data directory's ACL on Windows.
    true
}

#[cfg(unix)]
fn single_link(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    meta.nlink() == 1
}

#[cfg(not(unix))]
fn single_link(_meta: &fs::Metadata) -> bool {
    true
}

fn valid_model_id(model: &str) -> bool {
    !model.is_empty() && model.len() <= MAX_MODEL_ID_BYTES
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn journal(data: &Path, text: &str) -> PathBuf {
        let dir = prepare_gpu_recovery_dir(data).unwrap();
        let temp = tempfile::NamedTempFile::new_in(&dir).unwrap();
        fs::write(temp.path(), text).unwrap();
        let path = dir.join(FILE_NAME);
        temp.persist(&path).unwrap();
        path
    }

    #[test]
    fn only_a_missing_journal_in_a_verified_directory_counts_as_empty() {
        let data = tempfile::tempdir().unwrap();
        assert!(
            RecoveryStore::open(data.path())
                .unwrap()
                .records()
                .is_empty()
        );
        for body in [
            "",
            "{",
            r#"{"version":2,"paused":[]}"#,
            r#"{"version":1,"paused":[{"model_id":"","reason":"device_lost"}]}"#,
            r#"{"version":1,"paused":[{"model_id":"m","reason":"wrong"}]}"#,
            r#"{"version":1,"paused":[{"model_id":"m","reason":"device_lost"},{"model_id":"m","reason":"crash_burst"}]}"#,
        ] {
            journal(data.path(), body);
            assert!(RecoveryStore::open(data.path()).is_err(), "{body}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_symbolic_link_and_a_non_file_are_refused() {
        let data = tempfile::tempdir().unwrap();
        let valid = journal(data.path(), r#"{"version":1,"paused":[]}"#);
        let alternate = data.path().join("ordinary.json");
        fs::rename(&valid, &alternate).unwrap();
        std::os::unix::fs::symlink(&alternate, &valid).unwrap();
        assert!(RecoveryStore::open(data.path()).is_err());

        fs::remove_file(&valid).unwrap();
        fs::create_dir(&valid).unwrap();
        assert!(RecoveryStore::open(data.path()).is_err());
    }
}
