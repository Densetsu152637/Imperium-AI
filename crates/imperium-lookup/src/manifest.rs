//! The pack manifest (plan D3 and D5): a pack without its licence fields is refused.

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

/// The pack format version this reader accepts.
pub const SCHEMA_VERSION: u32 = 1;

/// What a pack holds, which decides routing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PackKind {
    /// Words: definitions, synonyms, inflections.
    Dictionary,
    /// API reference: fully qualified paths and signatures.
    Api,
}

/// The manifest stored in the pack's `manifest` table and beside it as `manifest.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// Pack name (`[a-z0-9-]`, at most 64).
    pub name: String,
    /// Pack version (`[A-Za-z0-9._-]`, at most 64).
    pub version: String,
    /// Upstream URL and dump or release id.
    pub upstream: String,
    /// Build time, RFC 3339.
    pub built_at: String,
    /// Commit of the builder that produced the pack.
    pub builder_commit: String,
    /// SPDX licence expression.
    pub licence: String,
    /// The exact attribution line to show.
    pub attribution: String,
    /// URL of the licence text.
    pub licence_url: String,
    /// Whether the licence is share-alike.
    pub share_alike: bool,
    /// Entry rows.
    pub rows: u64,
    /// Informational size; the lock file's size is the authoritative one.
    pub bytes: u64,
    /// Pack format version.
    pub schema: u32,
    /// Dictionary or API pack.
    pub kind: PackKind,
}

fn field(name: &str, value: &str, max: usize) -> Result<()> {
    if value.trim().is_empty() {
        return Err(Error::Manifest(format!("{name} is empty")));
    }
    if value.chars().count() > max {
        return Err(Error::Manifest(format!(
            "{name} is longer than {max} characters"
        )));
    }
    if value.chars().any(char::is_control) {
        return Err(Error::Manifest(format!("{name} has a control character")));
    }
    Ok(())
}

fn token(name: &str, value: &str, extra: &[char]) -> Result<()> {
    field(name, value, 64)?;
    let ok = |c: char| c.is_ascii_alphanumeric() || extra.contains(&c);
    if !value.chars().all(ok) {
        return Err(Error::Manifest(format!(
            "{name} has a character outside its alphabet"
        )));
    }
    Ok(())
}

impl Manifest {
    /// Parses and validates a manifest.
    pub fn parse(json: &str) -> Result<Self> {
        let manifest: Self =
            serde_json::from_str(json).map_err(|e| Error::Manifest(e.to_string()))?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Checks every field the reader relies on. The pack name and version end up in ids, so
    /// they cannot contain the id separators.
    pub fn validate(&self) -> Result<()> {
        token("name", &self.name, &['-'])?;
        if self.name.chars().any(|c| c.is_ascii_uppercase()) {
            return Err(Error::Manifest("name must be lower case".into()));
        }
        token("version", &self.version, &['.', '-', '_'])?;
        field("licence", &self.licence, 128)?;
        field("attribution", &self.attribution, 500)?;
        field("licence_url", &self.licence_url, 300)?;
        if !(self.licence_url.starts_with("https://") || self.licence_url.starts_with("http://")) {
            return Err(Error::Manifest("licence_url is not an http(s) URL".into()));
        }
        field("upstream", &self.upstream, 500)?;
        if self.schema != SCHEMA_VERSION {
            return Err(Error::Manifest(format!(
                "pack format {} is not the supported {SCHEMA_VERSION}",
                self.schema
            )));
        }
        Ok(())
    }
}
