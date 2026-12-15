//! The on-disk store of pins and pending updates.

use super::diff::Diff;
use super::error::{UpdateError, io};
use super::pins::{
    AcceptError, PINNED_CACHE, PINNED_TTL, PackStore, Pending, Pin, Pinned, PinnedPack,
    PinnedSnapshot, Pins,
};
use super::snapshot::{MIN_HASH_PREFIX, Snapshot, check_name};
use super::sources::write_atomic;
use crate::pack::Pack;
use imperium_api::time::unix_secs;
use std::collections::BTreeMap;
use std::path::Path;
use std::path::PathBuf;
use std::time::Instant;

impl PackStore {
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
