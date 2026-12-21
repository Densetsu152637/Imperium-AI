//! The on-disk store of pins and pending updates.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use imperium_api::time::unix_secs;
use serde::{Deserialize, Serialize};

use super::sources::write_atomic;
use super::{Diff, MIN_HASH_PREFIX, Snapshot, UpdateError, check_name, io};
use crate::pack::Pack;

/// An accepted version of a pack.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pin {
    /// The address the version was fetched from.
    pub url: String,
    /// The SHA-256 of the pack's content ([`Snapshot::hash`]).
    pub hash: String,
    /// The commit it was fetched at.
    pub commit: String,
    /// When it was accepted, in seconds since the Unix epoch.
    pub accepted: u64,
}

/// A fetched version waiting for the user's decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pending {
    /// The address the version was fetched from.
    pub url: String,
    /// The SHA-256 of the pack's content ([`Snapshot::hash`]).
    pub hash: String,
    /// The commit it was fetched at.
    pub commit: String,
    /// When it was fetched, in seconds since the Unix epoch.
    pub fetched: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Pins {
    #[serde(default)]
    packs: BTreeMap<String, Pin>,
}

/// A pinned pack that is ready to load.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedPack {
    /// The pack's name.
    pub name: String,
    /// The folder holding the pinned files.
    pub dir: PathBuf,
    /// The pinned content's SHA-256.
    pub hash: String,
}

/// The pinned packs that passed their hash check, and what was skipped.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pinned {
    /// The packs ready to load.
    pub packs: Vec<PinnedPack>,
    /// Why a pinned pack was skipped, in plain words.
    pub notices: Vec<String>,
}

/// A pinned version with its content.
#[derive(Debug, Clone)]
pub struct PinnedSnapshot {
    /// The accepted version's record.
    pub pin: Pin,
    /// The pinned files.
    pub snapshot: Snapshot,
}

/// Why an update could not be accepted.
#[derive(Debug, thiserror::Error)]
pub enum AcceptError {
    /// The pack has no staged update.
    #[error("{0} has no pending update; run imperium pack check first")]
    NoPending(String),
    #[error(
        "that is not the pending version ({0}); read it with imperium pack diff and pass its hash"
    )]
    /// The hash given is not the staged version's.
    HashMismatch(String),
    #[error(
        "this update has changes that may loosen what agents must do (see the marked items); read them, then accept again with --allow-loosening"
    )]
    /// The update has findings that may loosen what agents must do, and the user has not separately allowed that.
    Loosening,
    /// The staged files are not a loadable pack.
    #[error("the pending update is not a loadable pack: {0}")]
    NotAPack(String),
    /// The staged files changed after they were staged.
    #[error("the staged files no longer match their hash; run imperium pack check again")]
    Tampered,
    /// Reading or writing the store failed.
    #[error(transparent)]
    Update(#[from] UpdateError),
}

/// How long a verified [`PackStore::pinned`] result is reused, so one session start (which asks
/// for the packs and for their personalities) and a settings screen hash the packs once.
const PINNED_TTL: Duration = Duration::from_secs(2);

static PINNED_CACHE: Mutex<BTreeMap<PathBuf, (Instant, Pinned)>> = Mutex::new(BTreeMap::new());

/// Pins and pending updates, under `<data>/packs/`.
#[derive(Debug, Clone)]
pub struct PackStore {
    root: PathBuf,
}

impl PackStore {
    /// A store under `<data_dir>/packs/`.
    pub fn new(data_dir: &Path) -> Self {
        PackStore {
            root: data_dir.join("packs"),
        }
    }

    /// Where fetches may be unpacked before they are staged.
    pub fn scratch(&self) -> PathBuf {
        self.root.join(".scratch")
    }

    fn pins_file(&self) -> PathBuf {
        self.root.join("pins.toml")
    }

    fn pack_dir(&self, name: &str) -> Result<PathBuf, UpdateError> {
        check_name(name)?;
        Ok(self.root.join(name))
    }

    fn pending_dir(&self, name: &str) -> Result<PathBuf, UpdateError> {
        Ok(self.pack_dir(name)?.join("pending"))
    }

    fn read_pins(&self) -> Result<Pins, UpdateError> {
        let path = self.pins_file();
        match std::fs::read_to_string(&path) {
            Ok(text) => toml::from_str(&text)
                .map_err(|error| UpdateError::Invalid(format!("{}: {error}", path.display()))),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Pins::default()),
            Err(error) => Err(io(&path)(error)),
        }
    }

    fn write_pins(&self, pins: &Pins) -> Result<(), UpdateError> {
        std::fs::create_dir_all(&self.root).map_err(io(&self.root))?;
        let text = toml::to_string(pins)
            .map_err(|error| UpdateError::Invalid(format!("could not write the pins: {error}")))?;
        self.forget_cached();
        write_atomic(&self.pins_file(), &text)
    }

    /// Every pin, by pack name.
    pub fn pins(&self) -> Result<BTreeMap<String, Pin>, UpdateError> {
        Ok(self.read_pins()?.packs)
    }

    /// The pinned version of `name` with its files, checked against its hash.
    pub fn pinned_snapshot(&self, name: &str) -> Result<Option<PinnedSnapshot>, UpdateError> {
        let Some(pin) = self.read_pins()?.packs.remove(name) else {
            return Ok(None);
        };
        let dir = self.pack_dir(name)?.join(&pin.hash);
        let snapshot = Snapshot::read_verified(&dir)?;
        if snapshot.hash() != pin.hash {
            return Err(UpdateError::Invalid(format!(
                "the files of pack {name} no longer match the hash you accepted ({}); \
                 run imperium pack check to fetch it again",
                &pin.hash[..MIN_HASH_PREFIX.min(pin.hash.len())]
            )));
        }
        Ok(Some(PinnedSnapshot { pin, snapshot }))
    }

    /// Every pinned pack whose files still match their pin. A pack that does not is skipped
    /// with a notice rather than loaded.
    pub fn pinned(&self) -> Pinned {
        let mut cache = PINNED_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, pinned)) = cache.get(&self.root)
            && at.elapsed() < PINNED_TTL
        {
            return pinned.clone();
        }
        let pinned = self.pinned_fresh();
        cache.insert(self.root.clone(), (Instant::now(), pinned.clone()));
        pinned
    }

    fn forget_cached(&self) {
        PINNED_CACHE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.root);
    }

    fn pinned_fresh(&self) -> Pinned {
        let mut pinned = Pinned::default();
        let pins = match self.pins() {
            Ok(pins) => pins,
            Err(error) => {
                pinned
                    .notices
                    .push(format!("pinned packs skipped: {error}"));
                return pinned;
            }
        };
        for name in pins.keys() {
            match self.pinned_snapshot(name) {
                Ok(Some(found)) => pinned.packs.push(PinnedPack {
                    name: name.clone(),
                    dir: self.root.join(name).join(&found.pin.hash),
                    hash: found.pin.hash,
                }),
                Ok(None) => {}
                Err(error) => pinned.notices.push(format!("pack {name} skipped: {error}")),
            }
        }
        pinned
    }

    /// Keeps a fetched version for review, replacing any earlier one. Nothing is applied.
    pub fn stage(
        &self,
        name: &str,
        url: &str,
        commit: &str,
        snapshot: &Snapshot,
    ) -> Result<Pending, UpdateError> {
        let dir = self.pending_dir(name)?;
        if dir.exists() {
            std::fs::remove_dir_all(&dir).map_err(io(&dir))?;
        }
        snapshot.write(&dir.join("files"))?;
        let pending = Pending {
            url: url.to_string(),
            hash: snapshot.hash(),
            commit: commit.to_string(),
            fetched: unix_secs(),
        };
        let text = toml::to_string(&pending).map_err(|error| {
            UpdateError::Invalid(format!("could not write the update: {error}"))
        })?;
        let file = dir.join("pending.toml");
        std::fs::write(&file, text).map_err(io(&file))?;
        Ok(pending)
    }

    /// The staged update for `name` with its files, checked against its hash.
    pub fn pending(&self, name: &str) -> Result<Option<(Pending, Snapshot)>, AcceptError> {
        let dir = self.pending_dir(name)?;
        let file = dir.join("pending.toml");
        let text = match std::fs::read_to_string(&file) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(io(&file)(error).into()),
        };
        let pending: Pending = toml::from_str(&text)
            .map_err(|error| UpdateError::Invalid(format!("{}: {error}", file.display())))?;
        let snapshot = Snapshot::read_verified(&dir.join("files"))?;
        if snapshot.hash() != pending.hash {
            return Err(AcceptError::Tampered);
        }
        Ok(Some((pending, snapshot)))
    }

    /// Throws the staged update away. Returns whether there was one.
    pub fn reject(&self, name: &str) -> Result<bool, UpdateError> {
        let dir = self.pending_dir(name)?;
        if !dir.exists() {
            return Ok(false);
        }
        std::fs::remove_dir_all(&dir).map_err(io(&dir))?;
        Ok(true)
    }

    /// Removes everything held for `name`: its pin, its files and any staged update.
    pub fn forget(&self, name: &str) -> Result<(), UpdateError> {
        self.forget_cached();
        let mut pins = self.read_pins()?;
        if pins.packs.remove(name).is_some() {
            self.write_pins(&pins)?;
        }
        let dir = self.pack_dir(name)?;
        if dir.exists() {
            std::fs::remove_dir_all(&dir).map_err(io(&dir))?;
        }
        Ok(())
    }

    /// Pins the staged update. `hash` is what the user read: a prefix of at least
    /// [`MIN_HASH_PREFIX`] hex digits of the staged version's hash, so an update that changed
    /// since is not accepted by mistake. Changes that may loosen what agents must do need
    /// `allow_loosening` as well.
    pub fn accept(
        &self,
        name: &str,
        hash: &str,
        allow_loosening: bool,
    ) -> Result<Pin, AcceptError> {
        let (pending, snapshot) = self
            .pending(name)?
            .ok_or_else(|| AcceptError::NoPending(name.to_string()))?;
        let hash = hash
            .trim()
            .trim_start_matches("sha256:")
            .to_ascii_lowercase();
        if hash.len() < MIN_HASH_PREFIX || !pending.hash.starts_with(&hash) {
            return Err(AcceptError::HashMismatch(
                pending.hash[..MIN_HASH_PREFIX].to_string(),
            ));
        }
        // A pin that no longer verifies is no baseline; the explicit hash is the user's decision.
        let old = self.pinned_snapshot(name).ok().flatten();
        let diff = Diff::between(old.as_ref().map(|found| &found.snapshot), &snapshot);
        if diff.has_loosening() && !allow_loosening {
            return Err(AcceptError::Loosening);
        }
        let staged = self.pending_dir(name)?.join("files");
        Pack::load(&staged).map_err(|error| AcceptError::NotAPack(error.to_string()))?;

        let target = self.pack_dir(name)?.join(&pending.hash);
        if target.exists() {
            std::fs::remove_dir_all(&target).map_err(io(&target))?;
        }
        std::fs::rename(&staged, &target).map_err(io(&target))?;
        let pin = Pin {
            url: pending.url,
            hash: pending.hash,
            commit: pending.commit,
            accepted: unix_secs(),
        };
        let mut pins = self.read_pins()?;
        let previous = pins.packs.insert(name.to_string(), pin.clone());
        self.write_pins(&pins)?;
        if let Some(previous) = previous
            && previous.hash != pin.hash
        {
            let _ = std::fs::remove_dir_all(self.pack_dir(name)?.join(&previous.hash));
        }
        let _ = std::fs::remove_dir_all(self.pending_dir(name)?);
        Ok(pin)
    }
}
