//! Upstream artifacts: checked against their pin, then read member by member into memory.
//!
//! A builder never extracts an archive to disk, so a hostile member name cannot write anywhere;
//! only the members a builder asks for are kept, and every read is bounded.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

use crate::error::{Error, Result};

/// The wanted members of one or more archives: normalised member path to bytes.
pub type Members = BTreeMap<String, Vec<u8>>;

/// The largest single member a builder reads.
pub const MAX_MEMBER_BYTES: u64 = 512 * 1024 * 1024;

/// The most bytes of wanted members one artifact may hold.
pub const MAX_TOTAL_BYTES: u64 = 1024 * 1024 * 1024;

/// The SHA-256 and size of a file, as `lookup-packs pin` prints them.
pub fn pin(path: &Path) -> Result<(String, u64)> {
    let sha256 = imperium_lookup::hash::sha256_file(path)?;
    let size = std::fs::metadata(path)?.len();
    Ok((sha256, size))
}

/// Refuses an artifact that is not pinned or whose hash differs from its pin.
pub fn verify(path: &Path, expected: &str, label: &str) -> Result<()> {
    let expected = expected.trim();
    if expected.is_empty() {
        return Err(Error::new(format!(
            "upstream {label} is not pinned in the lock file; compute its hash with \
             `lookup-packs pin` and record it before building"
        )));
    }
    imperium_lookup::hash::verify(path, expected)
        .map_err(|e| Error::new(format!("upstream artifact {label} refused: {e}")))
}

/// A member path with `\` as `/` and no leading `./`.
fn normalise(name: &str) -> String {
    let name = name.replace('\\', "/");
    name.strip_prefix("./").unwrap_or(&name).to_owned()
}

fn too_big(name: &str) -> Error {
    Error::new(format!(
        "archive member {name} is larger than {MAX_MEMBER_BYTES} bytes"
    ))
}

fn keep(out: &mut Members, total: &mut u64, name: &str, reader: &mut impl Read) -> Result<()> {
    let mut bytes = Vec::new();
    reader.take(MAX_MEMBER_BYTES + 1).read_to_end(&mut bytes)?;
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    if len > MAX_MEMBER_BYTES {
        return Err(too_big(name));
    }
    *total = total.saturating_add(len);
    if *total > MAX_TOTAL_BYTES {
        return Err(Error::new(format!(
            "archive members to read exceed {MAX_TOTAL_BYTES} bytes"
        )));
    }
    out.insert(name.to_owned(), bytes);
    Ok(())
}

/// Reads the members of a `.tar.gz` (or `.tgz`) or `.zip` archive for which `wanted` is true.
/// Directories, links and every other member are skipped.
pub fn read_members(path: &Path, wanted: &dyn Fn(&str) -> bool) -> Result<Members> {
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let file = std::fs::File::open(path)?;
    let mut out = Members::new();
    let mut total = 0u64;
    if file_name.ends_with(".zip") {
        let mut archive = zip::ZipArchive::new(file)
            .map_err(|e| Error::new(format!("{} is not a readable zip: {e}", path.display())))?;
        for index in 0..archive.len() {
            let mut member = archive
                .by_index(index)
                .map_err(|e| Error::new(format!("{}: {e}", path.display())))?;
            if !member.is_file() {
                continue;
            }
            let name = normalise(member.name());
            if wanted(&name) {
                keep(&mut out, &mut total, &name, &mut member)?;
            }
        }
    } else if file_name.ends_with(".tar.gz") || file_name.ends_with(".tgz") {
        let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(file));
        for entry in archive.entries()? {
            let mut entry = entry?;
            if !entry.header().entry_type().is_file() {
                continue;
            }
            let name = normalise(&entry.path()?.to_string_lossy());
            if wanted(&name) {
                keep(&mut out, &mut total, &name, &mut entry)?;
            }
        }
    } else {
        return Err(Error::new(format!(
            "{} is neither a .tar.gz nor a .zip archive",
            path.display()
        )));
    }
    Ok(out)
}

/// The text of a member whose file name is `file_name`, whatever folder it is in.
pub fn member_text<'a>(members: &'a Members, file_name: &str) -> Result<&'a str> {
    let (path, bytes) = members
        .iter()
        .find(|(path, _)| path.rsplit('/').next() == Some(file_name))
        .ok_or_else(|| Error::new(format!("the archive has no {file_name}")))?;
    std::str::from_utf8(bytes).map_err(|_| Error::new(format!("{path} is not UTF-8 text")))
}
