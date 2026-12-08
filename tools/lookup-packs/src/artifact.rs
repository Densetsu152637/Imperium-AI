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

/// What one archive may make a builder read into memory. The defaults are the two constants
/// above; tests (and a stricter job) pass smaller ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// The largest single wanted member.
    pub member_bytes: u64,
    /// The most bytes of wanted members together.
    pub total_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            member_bytes: MAX_MEMBER_BYTES,
            total_bytes: MAX_TOTAL_BYTES,
        }
    }
}

/// The SHA-256 and size of a file, as `lookup-packs pin` prints them.
pub fn pin(path: &Path) -> Result<(String, u64)> {
    let sha256 = imperium_lookup::hash::sha256_file(path)?;
    let size = std::fs::metadata(path)?.len();
    Ok((sha256, size))
}

/// Refuses an artifact that is not pinned, whose size differs from the pinned `size` (checked
/// before the file is read, so an oversized download is never hashed; 0 means no size is
/// pinned), or whose hash differs from its pin.
pub fn verify(path: &Path, expected: &str, size: u64, label: &str) -> Result<()> {
    let expected = expected.trim();
    if expected.is_empty() {
        return Err(Error::new(format!(
            "upstream {label} is not pinned in the lock file; compute its hash with \
             `lookup-packs pin` and record it before building"
        )));
    }
    if size != 0 {
        let actual = std::fs::metadata(path)?.len();
        if actual != size {
            return Err(Error::new(format!(
                "upstream artifact {label} refused: size mismatch (the lock pins {size} bytes, \
                 the file has {actual})"
            )));
        }
    }
    imperium_lookup::hash::verify(path, expected)
        .map_err(|e| Error::new(format!("upstream artifact {label} refused: {e}")))
}

/// A member path with `\` as `/` and no leading `./`.
fn normalise(name: &str) -> String {
    let name = name.replace('\\', "/");
    name.strip_prefix("./").unwrap_or(&name).to_owned()
}

/// Whether a normalised member name stays inside the archive: not absolute, no drive letter and
/// no `..` part. Such a name is never read, so it cannot shadow a real member by its file name
/// (the builders look members up by file name) and could not write anywhere anyway.
fn contained(name: &str) -> bool {
    !name.starts_with('/')
        && name.as_bytes().get(1) != Some(&b':')
        && !name.split('/').any(|part| part == "..")
}

fn keep(
    out: &mut Members,
    total: &mut u64,
    limits: Limits,
    name: &str,
    reader: &mut impl Read,
) -> Result<()> {
    let mut bytes = Vec::new();
    reader
        .take(limits.member_bytes.saturating_add(1))
        .read_to_end(&mut bytes)?;
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    if len > limits.member_bytes {
        return Err(Error::new(format!(
            "archive member {name} is larger than {} bytes",
            limits.member_bytes
        )));
    }
    *total = total.saturating_add(len);
    if *total > limits.total_bytes {
        return Err(Error::new(format!(
            "archive members to read exceed {} bytes",
            limits.total_bytes
        )));
    }
    out.insert(name.to_owned(), bytes);
    Ok(())
}

/// Reads the members of a `.tar.gz` (or `.tgz`) or `.zip` archive for which `wanted` is true,
/// within the default [`Limits`].
pub fn read_members(path: &Path, wanted: &dyn Fn(&str) -> bool) -> Result<Members> {
    read_members_with(path, wanted, Limits::default())
}

/// [`read_members`] with explicit limits. Directories, links, every other member and any member
/// whose name leaves the archive (`../x`, `/x`) are skipped.
pub fn read_members_with(
    path: &Path,
    wanted: &dyn Fn(&str) -> bool,
    limits: Limits,
) -> Result<Members> {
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
            let name = normalise(
                &member
                    .name()
                    .map_err(|e| Error::new(format!("{}: {e}", path.display())))?,
            );
            if contained(&name) && wanted(&name) {
                keep(&mut out, &mut total, limits, &name, &mut member)?;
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
            if contained(&name) && wanted(&name) {
                keep(&mut out, &mut total, limits, &name, &mut entry)?;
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

/// Refuses a licence `text` that lacks any of the `marks` a real notice holds, so a build never
/// ships an empty or unrelated file as a licence.
pub fn require_marks(text: &str, label: &str, marks: &[&str]) -> Result<()> {
    match marks.iter().find(|mark| !text.contains(**mark)) {
        None => Ok(()),
        Some(mark) => Err(Error::new(format!(
            "{label} does not hold the expected licence text (it lacks {mark:?}); the pack is \
             not built without its licence"
        ))),
    }
}

/// The text of a member whose file name is `file_name`, whatever folder it is in.
pub fn member_text<'a>(members: &'a Members, file_name: &str) -> Result<&'a str> {
    let (path, bytes) = members
        .iter()
        .find(|(path, _)| path.rsplit('/').next() == Some(file_name))
        .ok_or_else(|| Error::new(format!("the archive has no {file_name}")))?;
    std::str::from_utf8(bytes).map_err(|_| Error::new(format!("{path} is not UTF-8 text")))
}
