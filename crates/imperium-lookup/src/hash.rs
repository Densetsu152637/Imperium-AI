//! Pack hashing: SHA-256 of the file, checked against the hash the daemon pinned.

use std::io::Read;
use std::path::Path;
use std::time::{Duration, SystemTime};

use sha2::{Digest, Sha256};

use crate::error::{Error, Result};

/// A verified pack is re-hashed at least this often.
pub const REHASH_INTERVAL: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// Lower-case hex SHA-256 of a file.
pub fn sha256_file(path: &Path) -> Result<String> {
    let mut file = std::fs::File::open(path).map_err(|source| Error::Io {
        path: path.to_owned(),
        source,
    })?;
    sha256_handle(path, &mut file)
}

/// Lower-case hex SHA-256 of an already opened file, so a caller hashes the very file it then
/// checks and opens. `path` is only used in errors.
pub fn sha256_handle(path: &Path, file: &mut std::fs::File) -> Result<String> {
    let io = |source| Error::Io {
        path: path.to_owned(),
        source,
    };
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = file.read(&mut buf).map_err(io)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// Checks the file against the pinned hash.
pub fn verify(path: &Path, expected: &str) -> Result<()> {
    check(sha256_file(path)?, expected)
}

/// Checks an opened file against the pinned hash.
pub fn verify_handle(path: &Path, file: &mut std::fs::File, expected: &str) -> Result<()> {
    check(sha256_handle(path, file)?, expected)
}

fn check(found: String, expected: &str) -> Result<()> {
    if found.eq_ignore_ascii_case(expected.trim()) {
        Ok(())
    } else {
        Err(Error::HashMismatch {
            expected: expected.to_owned(),
            found,
        })
    }
}

/// True when the last full verification is older than [`REHASH_INTERVAL`] (or lies in the
/// future, which a clock change or a planted marker can cause).
pub fn rehash_due(verified_at: SystemTime, now: SystemTime) -> bool {
    match now.duration_since(verified_at) {
        Ok(age) => age >= REHASH_INTERVAL,
        Err(_) => true,
    }
}
