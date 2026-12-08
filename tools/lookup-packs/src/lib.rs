//! Offline builders of the reference lookup packs.
//!
//! A builder turns a pinned upstream artifact (the WordNet database, the rustdoc JSON of the
//! standard library, the plain-text Python documentation) into one pack file in the format of
//! `imperium-lookup`. Builders run in CI and in release jobs, never inside the app and never at
//! query time. The only network access is the job's own download of an artifact; the builder
//! reads files from a folder and refuses any artifact whose SHA-256 differs from the pin in
//! `packs/lookup.lock`.
//!
//! The same input and the same builder commit give the same pack bytes: entries are written in
//! a fixed order and the manifest carries the pinned build time, not the clock.

pub mod artifact;
pub mod error;
pub mod lock;
pub mod python_docs;
pub mod rust_std;
mod rust_types;
pub mod wordnet;

use std::path::{Path, PathBuf};

use imperium_lookup::{Limits, Lookup, Manifest, NewEntry, OpenOptions, PackBuilder, Request};

pub use error::{Error, Result};

use artifact::Members;
use lock::PackEntry;

/// A pack written to disk.
#[derive(Debug, Clone)]
pub struct Built {
    /// Pack name.
    pub name: String,
    /// Pack version.
    pub version: String,
    /// The `pack.db` file.
    pub path: PathBuf,
    /// SHA-256 of `pack.db`, lower-case hex.
    pub sha256: String,
    /// Size of `pack.db` in bytes.
    pub bytes: u64,
    /// Entry rows.
    pub rows: u64,
    /// The licence file written next to `pack.db`.
    pub licence_path: PathBuf,
    /// SHA-256 of the licence file, lower-case hex.
    pub licence_sha256: String,
}

/// Writes `entries` as a pack into `dir` (`pack.db` and `manifest.json`).
pub fn write_pack(manifest: Manifest, entries: &[NewEntry], dir: &Path) -> Result<Built> {
    if entries.is_empty() {
        return Err(Error::new("the builder produced no entries"));
    }
    let name = manifest.name.clone();
    let version = manifest.version.clone();
    let mut builder = PackBuilder::create(dir, manifest)?;
    for entry in entries {
        builder.add(entry)?;
    }
    let path = builder.finish()?;
    let sha256 = imperium_lookup::hash::sha256_file(&path)?;
    let bytes = std::fs::metadata(&path)?.len();
    Ok(Built {
        name,
        version,
        path,
        sha256,
        bytes,
        rows: u64::try_from(entries.len()).unwrap_or(u64::MAX),
        licence_path: PathBuf::new(),
        licence_sha256: String::new(),
    })
}

/// The licence text a pack ships, taken from the upstream archive. An archive that does not hold
/// the text stops the build: a licence is never written from memory.
fn licence_text(pack: &str, members: &Members) -> Result<String> {
    match pack {
        "wordnet" => wordnet::licence(members),
        "rust-std" => rust_std::licence(members),
        "python-docs" => python_docs::licence(members),
        other => Err(Error::new(format!(
            "there is no builder for the pack {other:?}"
        ))),
    }
}

/// Builds one pack from the upstream artifacts in `input_dir` (file names as the lock lists
/// them) into `out_root/<name>/<version>/`.
///
/// Every artifact is checked against its pin before it is read. A missing pin, a hash that
/// differs or a file that is not there stops the build with nothing written.
pub fn build(
    entry: &PackEntry,
    input_dir: &Path,
    out_root: &Path,
    builder_commit: &str,
) -> Result<Built> {
    entry.validate()?;
    let manifest = entry.manifest(builder_commit)?;
    let wanted: fn(&str) -> bool = match entry.name.as_str() {
        "wordnet" => wordnet::wants,
        "rust-std" => rust_std::wants,
        "python-docs" => python_docs::wants,
        other => {
            return Err(Error::new(format!(
                "there is no builder for the pack {other:?}"
            )));
        }
    };
    let mut members = Members::new();
    for upstream in &entry.upstream {
        let path = input_dir.join(&upstream.name);
        artifact::verify(&path, &upstream.sha256, upstream.size, &upstream.name)?;
        members.extend(artifact::read_members(&path, &wanted)?);
    }
    let entries = match entry.name.as_str() {
        "wordnet" => wordnet::entries(&members)?,
        "rust-std" => rust_std::entries(&members)?,
        _ => python_docs::entries(&members, &entry.version)?,
    };
    // The licence is read before anything is written, so a missing text leaves no pack behind.
    let licence = licence_text(&entry.name, &members)?;
    let dir = out_root.join(&entry.name).join(&entry.version);
    let mut built = write_pack(manifest, &entries, &dir)?;
    let licence_path = dir.join(&entry.licence_file);
    std::fs::write(&licence_path, licence.as_bytes())?;
    built.licence_sha256 = imperium_lookup::hash::sha256_file(&licence_path)?;
    built.licence_path = licence_path;
    Ok(built)
}

/// Runs one query against one pack file, as the server would.
pub fn probe(pack: &Path, query: &str) -> Result<imperium_lookup::SearchResult> {
    let lookup = Lookup::open(
        &[(pack.to_path_buf(), OpenOptions::default())],
        Limits::default(),
    )?;
    let request = Request {
        query: query.to_owned(),
        ..Request::default()
    };
    Ok(lookup.search(&request)?)
}
