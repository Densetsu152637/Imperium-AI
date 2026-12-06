//! The pack lock file (`packs/lookup.lock`): which packs exist, where their upstream inputs come
//! from, and the hashes that pin both the inputs and the built packs.
//!
//! The file is TOML. An upstream artifact is pinned by its SHA-256 and size; a built pack is
//! pinned by the `release` table once the pack has been published. A `release` in state
//! `pending` has not been published yet, and the installer treats it as not installable.

use std::collections::BTreeSet;
use std::path::Path;

use imperium_lookup::{Manifest, PackKind, SCHEMA_VERSION};
use serde::Deserialize;

use crate::error::{Error, Result};

/// The lock file format version this tool reads.
pub const LOCK_SCHEMA: u32 = 1;

/// The whole lock file.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lock {
    /// Lock file format version.
    pub schema: u32,
    /// Pinned packs, in the order they are listed.
    #[serde(default)]
    pub pack: Vec<PackEntry>,
}

/// One pack.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackEntry {
    /// Pack name (`[a-z0-9-]`).
    pub name: String,
    /// Pack version.
    pub version: String,
    /// `dictionary` or `api`.
    pub kind: String,
    /// `core` (installed with the app) or `optional`.
    pub tier: String,
    /// SPDX licence expression, or a `LicenseRef-` for a licence SPDX does not list.
    pub licence: String,
    /// URL of the licence text.
    pub licence_url: String,
    /// The exact attribution line shown with every result.
    pub attribution: String,
    /// Whether the licence is share-alike.
    pub share_alike: bool,
    /// Whether the licence handling of a share-alike pack is cleared. The installer refuses a
    /// share-alike entry without it.
    #[serde(default)]
    pub licence_cleared: bool,
    /// Name of the licence file written next to `pack.db`: the licence text taken from the
    /// upstream archive, which a redistributed pack ships with the data. Default `LICENSE`.
    #[serde(default = "default_licence_file")]
    pub licence_file: String,
    /// The manifest's `upstream` text: the upstream URL and the release or dump id.
    pub upstream_note: String,
    /// Build time recorded in the manifest, RFC 3339 UTC. Fixed by the pin, so a rebuild of the
    /// same input gives the same bytes.
    pub built_at: String,
    /// The upstream artifacts the builder reads.
    pub upstream: Vec<Upstream>,
    /// The published pack.
    pub release: Release,
}

/// One upstream input artifact.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Upstream {
    /// File name the builder expects in its input folder.
    pub name: String,
    /// Where it is downloaded from (HTTPS, a version-pinned URL).
    pub url: String,
    /// SHA-256 of the artifact, lower-case hex. Empty means not pinned yet, which the builder
    /// refuses.
    #[serde(default)]
    pub sha256: String,
    /// Size in bytes.
    #[serde(default)]
    pub size: u64,
}

/// The published, built pack.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Release {
    /// `pending` (not published) or `built`.
    pub state: String,
    /// Download URL, revision-pinned.
    #[serde(default)]
    pub url: String,
    /// Size of `pack.db` in bytes: the cap the downloader enforces.
    #[serde(default)]
    pub size: u64,
    /// SHA-256 of `pack.db`, lower-case hex.
    #[serde(default)]
    pub sha256: String,
    /// Hosts a redirect of the download may reach.
    #[serde(default)]
    pub redirect_hosts: Vec<String>,
    /// SHA-256 of the licence file published with the pack, lower-case hex.
    #[serde(default)]
    pub licence_sha256: String,
}

fn default_licence_file() -> String {
    "LICENSE".to_owned()
}

fn is_hex64(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_host(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 253
        && !text.starts_with(['.', '-'])
        && !text.ends_with(['.', '-'])
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
}

/// `YYYY-MM-DDTHH:MM:SSZ`.
fn is_utc_timestamp(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 20
        && bytes.iter().enumerate().all(|(i, b)| match i {
            4 | 7 => *b == b'-',
            10 => *b == b'T',
            13 | 16 => *b == b':',
            19 => *b == b'Z',
            _ => b.is_ascii_digit(),
        })
}

fn is_commit(text: &str) -> bool {
    (7..=40).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_hexdigit())
}

impl Lock {
    /// Parses and validates a lock file.
    pub fn parse(text: &str) -> Result<Self> {
        let lock: Self = toml::from_str(text)?;
        lock.validate()?;
        Ok(lock)
    }

    /// Reads, parses and validates a lock file.
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| Error::new(format!("cannot read {}: {e}", path.display())))?;
        Self::parse(&text)
    }

    /// The entry of a pack.
    pub fn pack(&self, name: &str) -> Option<&PackEntry> {
        self.pack.iter().find(|p| p.name == name)
    }

    /// Checks every entry. A malformed lock is refused whole.
    pub fn validate(&self) -> Result<()> {
        if self.schema != LOCK_SCHEMA {
            return Err(Error::new(format!(
                "lock schema {} is not the supported {LOCK_SCHEMA}",
                self.schema
            )));
        }
        let mut seen = BTreeSet::new();
        for pack in &self.pack {
            if !seen.insert(pack.name.as_str()) {
                return Err(Error::new(format!("pack {} is listed twice", pack.name)));
            }
            pack.validate()
                .map_err(|e| Error::new(format!("pack {}: {e}", pack.name)))?;
        }
        Ok(())
    }
}

impl PackEntry {
    /// The pack kind named by `kind`.
    pub fn pack_kind(&self) -> Result<PackKind> {
        match self.kind.as_str() {
            "dictionary" => Ok(PackKind::Dictionary),
            "api" => Ok(PackKind::Api),
            other => Err(Error::new(format!(
                "kind {other:?} is not dictionary or api"
            ))),
        }
    }

    /// The manifest of the pack this entry describes. `rows` and `bytes` are filled by the
    /// builder; the manifest is validated here, so a pack without its licence fields is never
    /// built.
    pub fn manifest(&self, builder_commit: &str) -> Result<Manifest> {
        if !is_commit(builder_commit) {
            return Err(Error::new(
                "the builder commit is not 7 to 40 hexadecimal characters",
            ));
        }
        let manifest = Manifest {
            name: self.name.clone(),
            version: self.version.clone(),
            upstream: self.upstream_note.clone(),
            built_at: self.built_at.clone(),
            builder_commit: builder_commit.to_owned(),
            licence: self.licence.clone(),
            attribution: self.attribution.clone(),
            licence_url: self.licence_url.clone(),
            share_alike: self.share_alike,
            rows: 0,
            bytes: 0,
            schema: SCHEMA_VERSION,
            kind: self.pack_kind()?,
        };
        manifest.validate()?;
        Ok(manifest)
    }

    /// Checks the entry on its own.
    pub fn validate(&self) -> Result<()> {
        // The manifest rules (alphabets, lengths, licence fields) are the reader's, so the lock
        // cannot name a pack the reader would refuse.
        self.manifest("0000000")?;
        if !matches!(self.tier.as_str(), "core" | "optional") {
            return Err(Error::new(format!(
                "tier {:?} is not core or optional",
                self.tier
            )));
        }
        if !is_utc_timestamp(&self.built_at) {
            return Err(Error::new("built_at is not YYYY-MM-DDTHH:MM:SSZ"));
        }
        if self.share_alike && !self.licence_cleared {
            return Err(Error::new(
                "a share-alike pack needs licence_cleared = true before it is listed",
            ));
        }
        if self.licence_file.is_empty()
            || self.licence_file.contains(['/', '\\'])
            || self.licence_file.contains("..")
            || self.licence_file.chars().any(char::is_control)
            || matches!(self.licence_file.as_str(), "pack.db" | "manifest.json")
        {
            return Err(Error::new(format!(
                "licence_file {:?} is not a plain file name",
                self.licence_file
            )));
        }
        if self.upstream.is_empty() {
            return Err(Error::new("no upstream artifact is listed"));
        }
        let mut names = BTreeSet::new();
        for artifact in &self.upstream {
            artifact.validate()?;
            if !names.insert(artifact.name.as_str()) {
                return Err(Error::new(format!(
                    "upstream {} is listed twice",
                    artifact.name
                )));
            }
        }
        self.release.validate()?;
        if self.release.state == "built" && self.upstream.iter().any(|u| u.sha256.is_empty()) {
            return Err(Error::new("a built pack needs every upstream hash pinned"));
        }
        Ok(())
    }
}

impl Upstream {
    fn validate(&self) -> Result<()> {
        if self.name.is_empty()
            || self.name.contains(['/', '\\'])
            || self.name.contains("..")
            || self.name.chars().any(char::is_control)
        {
            return Err(Error::new(format!(
                "upstream name {:?} is not a plain file name",
                self.name
            )));
        }
        if !self.url.starts_with("https://") {
            return Err(Error::new(format!(
                "upstream {} is not an HTTPS URL",
                self.name
            )));
        }
        if !self.sha256.is_empty() && !is_hex64(&self.sha256) {
            return Err(Error::new(format!(
                "upstream {} has a malformed SHA-256",
                self.name
            )));
        }
        Ok(())
    }
}

impl Release {
    fn validate(&self) -> Result<()> {
        match self.state.as_str() {
            "pending" => Ok(()),
            "built" => {
                if !self.url.starts_with("https://") {
                    return Err(Error::new("a built release needs an HTTPS url"));
                }
                if self.size == 0 {
                    return Err(Error::new("a built release needs its size"));
                }
                if !is_hex64(&self.sha256) {
                    return Err(Error::new("a built release needs a SHA-256"));
                }
                if !is_hex64(&self.licence_sha256) {
                    return Err(Error::new(
                        "a built release needs the SHA-256 of its licence file",
                    ));
                }
                if self.redirect_hosts.is_empty() || !self.redirect_hosts.iter().all(|h| is_host(h))
                {
                    return Err(Error::new(
                        "a built release needs a redirect allow-list of bare host names",
                    ));
                }
                Ok(())
            }
            other => Err(Error::new(format!(
                "release state {other:?} is not pending or built"
            ))),
        }
    }
}
