//! A small operator-owned journal of paused models. The daemon owns this directory while running.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use imperium_config::{DirectorySecrets, MAX_SECRET_FILE_BYTES, SecretName};
use serde::{Deserialize, Serialize};

use super::recovery::RecoveryPause;

mod paths;
#[cfg(test)]
mod tests;

pub use paths::{GPU_RECOVERY_DIR, prepare_gpu_recovery_dir};
use paths::{validate_directory, validate_file};

const VERSION: u32 = 1;
const MAX_MODEL_ID_BYTES: usize = 2048;
type Records = BTreeMap<String, RecoveryPause>;

pub(super) struct RecoveryStore {
    dir: PathBuf,
    paused: Records,
    clearing: Records,
    #[cfg(test)]
    pub(super) after_install: Option<AfterInstall>,
}

#[cfg(test)]
type AfterInstall = Box<dyn FnMut(SnapshotName, &Records) -> io::Result<()> + Send>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SnapshotName {
    Paused,
    Clearing,
}

impl SnapshotName {
    fn filename(self) -> &'static str {
        match self {
            Self::Paused => "paused.json",
            Self::Clearing => "clearing.json",
        }
    }
}

#[derive(PartialEq, Eq)]
enum Commit {
    Durable,
    FinishClear,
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
        let paused = read_records(&dir, SnapshotName::Paused)?;
        let clearing = read_records(&dir, SnapshotName::Clearing)?;
        Ok(Self {
            dir,
            paused,
            clearing,
            #[cfg(test)]
            after_install: None,
        })
    }

    pub(super) fn records(&self) -> Records {
        let mut records = self.clearing.clone();
        records.extend(self.paused.clone());
        records
    }

    pub(super) fn pause(&mut self, model: String, reason: RecoveryPause) -> io::Result<()> {
        self.verify_unchanged(&model)?;
        let mut paused = self.paused.clone();
        paused.insert(model, reason);
        // Even matching contents can be awaiting a directory sync from a failed write.
        self.write(SnapshotName::Paused, paused, Commit::Durable)
    }

    pub(super) fn clear(&mut self, model: &str, cancelled: impl Fn() -> bool) -> io::Result<()> {
        self.verify_unchanged(model)?;
        live_request(&cancelled)?;
        let reason = self.paused.get(model).or_else(|| self.clearing.get(model));
        let Some(reason) = reason.copied() else {
            // The live pause never reached disk. A verified successful boot can still clear it.
            return Ok(());
        };
        // Leave durable evidence of the pending clear before removing the primary pause. If the
        // main replacement is visible but its sync fails, reopening still sees this model paused.
        let mut clearing = self.clearing.clone();
        clearing.insert(model.to_owned(), reason);
        self.write(SnapshotName::Clearing, clearing, Commit::Durable)?;

        let mut paused = self.paused.clone();
        paused.remove(model);
        self.write(SnapshotName::Paused, paused, Commit::Durable)?;
        live_request(&cancelled)?;

        let mut clearing = self.clearing.clone();
        clearing.remove(model);
        // The clear commits at this replacement. If the final directory sync fails, a power loss
        // can restore the conservative marker, but an ordinary restart sees the committed clear.
        self.write(SnapshotName::Clearing, clearing, Commit::FinishClear)
    }

    fn verify_unchanged(&self, model: &str) -> io::Result<()> {
        if !valid_model_id(model) {
            return Err(invalid("the model ID cannot be stored"));
        }
        validate_directory(&self.dir)?;
        if read_records(&self.dir, SnapshotName::Paused)? != self.paused
            || read_records(&self.dir, SnapshotName::Clearing)? != self.clearing
        {
            return Err(invalid(
                "the GPU recovery journal changed while the daemon was running",
            ));
        }
        Ok(())
    }

    fn write(&mut self, name: SnapshotName, records: Records, commit: Commit) -> io::Result<()> {
        let file = replace_snapshot(&self.dir, name, &records);
        let stored = match name {
            SnapshotName::Paused => &mut self.paused,
            SnapshotName::Clearing => &mut self.clearing,
        };
        let file = match file {
            Ok(file) => file,
            Err(error) => {
                // Only a verified candidate can reconcile an ambiguous replacement. In
                // particular, the final intent removal either reads as committed or stays blocked.
                if read_records(&self.dir, name).is_ok_and(|actual| actual == records) {
                    *stored = records;
                    if commit == Commit::FinishClear {
                        tracing::warn!(kind = ?error.kind(), "GPU recovery clear confirmed by journal readback");
                        return Ok(());
                    }
                }
                return Err(error);
            }
        };
        // An installed replacement is now readable. A later sync failure must not leave the
        // in-memory copy behind and make unrelated pauses look like outside modifications.
        *stored = records;
        validate_file(&self.dir.join(name.filename()), &file.metadata()?)?;
        #[cfg(test)]
        let synced = self
            .after_install
            .as_mut()
            .map_or(Ok(()), |hook| hook(name, stored))
            .and_then(|()| sync_snapshot(&file, &self.dir));
        #[cfg(not(test))]
        let synced = sync_snapshot(&file, &self.dir);
        if commit == Commit::FinishClear {
            if let Err(error) = synced {
                tracing::warn!(kind = ?error.kind(), "GPU recovery clear committed but its last sync failed");
            }
            return Ok(());
        }
        synced
    }
}

fn sync_snapshot(
    file: &fs::File,
    #[cfg_attr(not(unix), allow(unused_variables))] dir: &Path,
) -> io::Result<()> {
    file.sync_all()?;
    #[cfg(unix)]
    fs::File::open(dir)?.sync_all()?;
    Ok(())
}

fn replace_snapshot(dir: &Path, name: SnapshotName, records: &Records) -> io::Result<fs::File> {
    let snapshot = Snapshot {
        version: VERSION,
        paused: records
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
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    #[cfg(windows)]
    imperium_ipc::restrict_to_current_user(temp.path())?;
    validate_file(temp.path(), &temp.as_file().metadata()?)?;
    temp.write_all(&bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(dir.join(name.filename()))
        .map_err(|error| error.error)
}

fn read_records(dir: &Path, name: SnapshotName) -> io::Result<Records> {
    let file = dir.join(name.filename());
    match fs::symlink_metadata(&file) {
        Ok(meta) => validate_file(&file, &meta)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(error) => return Err(error),
    }
    // Reuse the bounded no-follow reader. The file name is constant for arbitrary model IDs.
    let name = name
        .filename()
        .parse::<SecretName>()
        .map_err(io::Error::other)?;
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

fn valid_model_id(model: &str) -> bool {
    !model.is_empty() && model.len() <= MAX_MODEL_ID_BYTES
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn live_request(cancelled: impl Fn() -> bool) -> io::Result<()> {
    if cancelled() {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "the model test was cancelled",
        ));
    }
    Ok(())
}
